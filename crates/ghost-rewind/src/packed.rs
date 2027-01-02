//! Optional dense storage for a guarded base. No paths, sizes or offsets
//! come from the pack. Its layout is derived from the verified manifest.
use super::*;
use std::ops::Range;

const MAX_PACK: usize = 64 * 1024 * 1024;
const MAX_FILE: u64 = 64 * 1024;
const NAME: &str = "data.pack";

pub(super) struct Payload {
    pub dir: PathBuf,
    pub pack: Option<Pack>,
}

impl Payload {
    pub fn directory(dir: PathBuf) -> Self {
        Self { dir, pack: None }
    }

    pub fn is_packed(dir: &Path) -> Result<bool> {
        match dir.join(NAME).symlink_metadata() {
            Ok(m) => {
                ensure!(
                    cfg!(unix)
                        && m.is_file()
                        && matches!(dir.join("data").symlink_metadata(), Err(e) if e.kind()==io::ErrorKind::NotFound),
                    "invalid or ambiguous packed base"
                );
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub fn packed(dir: &Path, tree: &Tree) -> Result<Self> {
        let pack = Pack::read(&dir.join(NAME), tree)?;
        Ok(Self {
            dir: dir.join("data"),
            pack: Some(pack),
        })
    }

    pub fn create(root: &Path, staging: &Path, dest: &Path, tree: &Tree) -> Result<Self> {
        use std::io::Write;
        let size = layout(tree)?;
        let mut bytes = vec![0; size];
        let mut tail = bytes.as_mut_slice();
        let mut jobs = Vec::new();
        for (p, node) in tree {
            if let Node::File(_, permissions, len) = node {
                let (out, rest) = tail.split_at_mut(*len as usize);
                tail = rest;
                jobs.push((p, *permissions, out));
            }
        }
        #[cfg(target_os = "macos")]
        let dir = pin_dir(root)?;
        #[cfg(unix)]
        let dev = root.metadata()?.dev();
        parallel(&mut jobs, |(p, permissions, out)| {
            #[cfg(target_os = "macos")]
            let (mut input, m) = open_relative(&dir, p)?;
            #[cfg(not(target_os = "macos"))]
            let (mut input, m) = open_regular(&root.join(*p))?;
            #[cfg(unix)]
            ensure!(
                m.dev() == dev && m.nlink() == 1,
                "nested mount or hard link in packed base"
            );
            ensure!(
                mode(&m) == *permissions && m.len() == out.len() as u64,
                "file changed during packing"
            );
            input.read_exact(out)?;
            ensure!(input.read(&mut [0])? == 0, "file grew during packing");
            Ok(())
        })?;
        let path = staging.join(NAME);
        let mut options = File::options();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut out = options.open(&path)?;
        out.write_all(&bytes)?;
        out.sync_all()?;
        drop(out);
        drop(bytes);
        let pack = Pack::read(&path, tree)?;
        Ok(Self {
            dir: dest.join("data"),
            pack: Some(pack),
        })
    }
}

fn layout(tree: &Tree) -> Result<usize> {
    ensure!(
        cfg!(unix) && tree.len() <= MAX_NODES,
        "packed bases require Unix and a bounded tree"
    );
    let mut size = 0;
    for (path, node) in tree {
        let parent = path.parent().context("empty packed path")?;
        ensure!(
            !ghost_core::reserved(path)
                && path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && (parent.as_os_str().is_empty()
                    || matches!(tree.get(parent), Some(Node::Dir(_)))),
            "unsafe packed path"
        );
        match node {
            Node::Dir(mode) if *mode <= 0o777 => (),
            Node::File(_, mode, len) if *mode <= 0o777 && *len <= MAX_FILE => {
                size += *len as usize;
                ensure!(size <= MAX_PACK, "packed base exceeds 64 MiB");
            }
            _ => bail!(
                "pack requires regular files up to 64 KiB and ordinary directory and file modes"
            ),
        }
    }
    Ok(size)
}

pub(super) struct Pack {
    bytes: Vec<u8>,
    ranges: BTreeMap<PathBuf, Range<usize>>,
}

impl Pack {
    fn read(path: &Path, tree: &Tree) -> Result<Self> {
        let size = layout(tree)?;
        let file = internal_file(path, false)?;
        ensure!(
            file.metadata()?.len() == size as u64,
            "packed length mismatch"
        );
        let mut bytes = Vec::with_capacity(size + 1);
        file.take(size as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() == size, "packed length changed");
        let mut offset = 0;
        let mut ranges = Vec::new();
        for (path, node) in tree {
            if let Node::File(expected, _, len) = node {
                let end = offset + *len as usize;
                ensure!(
                    hex_digest(Sha256::digest(&bytes[offset..end]).into())? == *expected,
                    "packed SHA-256 mismatch"
                );
                ranges.push((path.clone(), offset..end));
                offset = end;
            }
        }
        Ok(Self {
            bytes,
            ranges: ranges.into_iter().collect(),
        })
    }

    pub fn get(&self, p: &Path) -> Option<&[u8]> {
        self.ranges.get(p).map(|r| &self.bytes[r.clone()])
    }

    // Only write a fresh staging tree. A patch always takes precedence,
    // and the final full subtree verification checks modes and contents.
    pub fn stage(&self, patch: Option<&Patch>, dst: &Path, selected: &Tree) -> Result<()> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir(dst)?;
        let mut files = Vec::new();
        for (path, node) in selected {
            match node {
                Node::Dir(_) => fs::create_dir(dst.join(path))?,
                Node::File(_, permissions, expected_size) => {
                    files.push((path, permissions, expected_size))
                }
                Node::Link(_) => bail!("link in packed checkpoint"),
            }
        }
        // Parents exist before workers start. Install directory modes only after all writes finish.
        parallel(&mut files, |job| {
            let (path, permissions, expected_size) = *job;
            let to = dst.join(path);
            ensure!(*permissions <= 0o777, "unsafe packed file mode");
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o600);
            let mut out = options.open(&to)?;
            if let Some(layer) = patch.filter(|l| l.files.contains(path)) {
                // Patch files can exceed the per-file pack size.
                let (input, meta) = open_regular(&layer.dir.join(path))?;
                ensure!(
                    meta.len() == *expected_size && *expected_size <= MAX_BYTES,
                    "patch size changed"
                );
                ensure!(
                    io::copy(&mut input.take(meta.len() + 1), &mut out)? == meta.len(),
                    "patch changed"
                );
            } else {
                let data = self.get(path).context("missing packed file")?;
                out.write_all(data)?;
            }
            #[cfg(unix)]
            out.set_permissions(fs::Permissions::from_mode(*permissions))?;
            Ok(())
        })?;
        #[cfg(unix)]
        for (p, node) in selected.iter().rev() {
            if let Node::Dir(m) = node {
                fs::set_permissions(dst.join(p), fs::Permissions::from_mode(*m))?;
            }
        }
        ensure!(
            verify_tree(dst, ScanMode::Staged, selected)?,
            "packed stage mismatch"
        );
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn fixture() -> Result<(TempDir, PathBuf)> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        fs::create_dir_all(root.join("src/empty"))?;
        for i in 0..140 {
            fs::write(root.join(format!("src/{i}")), format!("line {i}"))?;
        }
        fs::write(root.join("src/zero"), [])?;
        fs::write(root.join("src/đổi"), [0, 1, 0, 255])?;
        fs::set_permissions(root.join("src/4"), fs::Permissions::from_mode(0o755))?;
        Ok((tmp, root))
    }

    fn begin(root: &Path) -> Result<()> {
        let w = Workspace::lock(root, false)?;
        let s = w.begin_packed(&Action::ReadFile {
            path: "src/0".into(),
        })?;
        assert!(s.packed_base() && !s.cow && !s.reused);
        assert_eq!(
            s.timing(Default::default(), Default::default()).backend,
            "packed"
        );
        Ok(())
    }

    #[test]
    fn pending_pack_patch_reuse_fork_and_structural_restore() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let original = scan(&root, true)?;
        begin(&root)?;
        let w = Workspace::lock(&root, true)?;
        let base = w.inspect(1)?;
        assert!(base.packed_base());
        assert_eq!(base.packed_bytes(Path::new("src/zero")), Some(&[][..]));
        assert_eq!(
            base.packed_bytes(Path::new("src/đổi")),
            Some(&[0, 1, 0, 255][..])
        );
        let archive = w.store.join("1/data.pack");
        assert_eq!(archive.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(archive.metadata()?.len(), base.bytes());
        assert!(!w.store.join("1/data").exists());
        fs::write(root.join("src/0"), vec![1; 70_000])?;
        fs::remove_file(root.join("src/1"))?;
        fs::write(root.join("src/new"), "new")?;
        let target = scan(&root, true)?;
        let patch = crate::tests::guarded(&w)?;
        assert!(patch.packed_base());
        assert_eq!(patch.patch_files(), Some(2));
        assert!(patch.packed_bytes(Path::new("src/0")).is_none());
        assert!(patch.packed_bytes(Path::new("src/1")).is_none());
        assert_eq!(patch.packed_bytes(Path::new("src/4")), Some(&b"line 4"[..]));
        let reused = crate::tests::guarded(&w)?;
        assert!(reused.reused && reused.packed_base());
        let dst = TempDir::new()?;
        let fork = dst.path().canonicalize()?.join("copy");
        assert!(!w.inspect(reused.id)?.fork(&fork)?);
        assert!(scan(&fork, false)? == target);
        fs::remove_dir_all(root.join("src"))?;
        w.rewind_to(reused.id)?;
        assert!(scan(&root, true)? == target);
        w.rewind_to(base.id)?;
        assert!(scan(&root, true)? == original);
        Ok(())
    }

    #[test]
    fn pack_corruption_or_replacement_blocks_restore_before_mutation() -> Result<()> {
        let (_tmp, root) = fixture()?;
        begin(&root)?;
        let w = Workspace::lock(&root, true)?;
        let path = w.store.join("1/data.pack");
        let bytes = fs::read(&path)?;
        let live = root.join("src/1");
        fs::write(&live, "patched")?;
        let s = crate::tests::guarded(&w)?;
        fs::write(&live, "later")?;
        let reject = || -> Result<()> {
            assert!(w.inspect(1).is_err());
            assert!(w.rewind_to(s.id).is_err());
            assert!(w
                .begin_guarded(&Action::ReadFile {
                    path: "src/0".into()
                })
                .is_err());
            assert_eq!(fs::read(&live)?, b"later");
            assert_eq!(w.ledger().read()?.len(), 2);
            assert_eq!(Workspace::pending_operation(&root, 2)?, None);
            Ok(())
        };
        let mut bad = bytes.clone();
        bad[0] ^= 1;
        fs::write(&path, &bad)?;
        reject()?;
        fs::write(&path, &bytes[1..])?;
        reject()?;
        fs::write(&path, [bytes.as_slice(), b"x"].concat())?;
        reject()?;
        fs::write(&path, &bytes)?;
        let other = w.store.join("1/other");
        fs::hard_link(&path, &other)?;
        reject()?;
        fs::remove_file(&path)?;
        symlink(&other, &path)?;
        reject()?;
        Ok(())
    }

    #[test]
    fn invalid_pack_inputs_are_rejected_before_publication() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let path = root.join("bad");
        fs::write(&path, vec![0; MAX_FILE as usize + 1])?;
        assert!(begin(&root).is_err());
        fs::remove_file(&path)?;
        symlink("src/1", &path)?;
        assert!(begin(&root).is_err());
        fs::remove_file(&path)?;
        fs::hard_link(root.join("src/1"), &path)?;
        assert!(begin(&root).is_err());
        assert_eq!(Workspace::pending_operation(&root, 0)?, None);
        let mut tree = Tree::new();
        for i in 0..1025 {
            tree.insert(
                format!("file{i}").into(),
                Node::File(String::new(), 0o644, MAX_FILE),
            );
        }
        assert!(layout(&tree).is_err());
        for bad in [
            "../escape",
            "/absolute",
            "missing/child",
            ".env",
            ".ghostos/config",
        ] {
            let tree = Tree::from([(bad.into(), Node::Dir(0o755))]);
            assert!(layout(&tree).is_err());
        }
        Ok(())
    }
}
