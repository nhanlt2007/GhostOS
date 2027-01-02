//! A checkpoint owns either a full tree or a sparse patch against one full tree.
//! A Merkle delta binds file edits and deletions to a single verified base.
use super::*;

pub(super) struct VerifiedBase {
    id: u64,
    pub(super) data: Payload,
    pub(super) tree: Tree,
    index: Option<merkle::Index>,
}
pub(super) const MIN_NODES: usize = 128;

pub(super) struct Patch {
    pub dir: PathBuf,
    pub files: BTreeSet<PathBuf>,
}

pub(super) fn source<'a>(base: &'a Path, patch: Option<&'a Patch>, path: &Path) -> &'a Path {
    match patch {
        Some(p) if p.files.contains(path) => &p.dir,
        _ => base,
    }
}

// A partial copy must never run recursive cp on a directory that has
// unselected siblings. Only copy named regular files, grouped by parent.
fn copy_files(base: &Path, patch: Option<&Patch>, dst: &Path, tree: &Tree) -> Result<()> {
    let mut batches: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut dirs = Vec::new();
    for (path, node) in tree {
        match node {
            Node::Dir(_) => {
                fs::create_dir(dst.join(path))?;
                dirs.push(path);
            }
            Node::File(..) => batches
                .entry(dst.join(path.parent().context("invalid file")?))
                .or_default()
                .push(source(base, patch, path).join(path)),
            Node::Link(_) => bail!("unsupported link in patch"),
        }
    }
    for (dest, files) in batches {
        cp(&files, &dest, false)?;
    }
    for path in dirs.into_iter().rev() {
        fs::set_permissions(
            dst.join(path),
            base.join(path).symlink_metadata()?.permissions(),
        )?;
    }
    Ok(())
}

pub(super) fn materialize(
    base: &Path,
    patch: Option<&Patch>,
    dst: &Path,
    tree: &Tree,
    prefer_clone: bool,
) -> Result<bool> {
    fs::create_dir(dst)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if prefer_clone && !tree.is_empty() && clone_tree(base, dst, tree, patch).is_ok() {
        ensure!(
            verify_tree(dst, ScanMode::Staged, tree)?,
            "patch clone verification failed"
        );
        return Ok(true);
    }
    if prefer_clone && !tree.is_empty() {
        fs::remove_dir_all(dst)?;
        fs::create_dir(dst)?;
    }
    copy_files(base, patch, dst, tree)?;
    ensure!(
        verify_tree(dst, ScanMode::Staged, tree)?,
        "patch copy verification failed"
    );
    Ok(false)
}

// Include directory modes and empty directories when reconstructing a subtree.
pub(super) fn subset(tree: &Tree, roots: &BTreeSet<PathBuf>) -> Tree {
    let mut out = Tree::new();
    for root in roots {
        if !tree.contains_key(root) {
            continue;
        }
        for parent in root.ancestors().skip(1) {
            let Some(node) = tree.get(parent) else { break };
            if out.insert(parent.to_owned(), node.clone()).is_some() {
                break;
            }
        }
        for (path, node) in tree
            .range(root.clone()..)
            .take_while(|(p, _)| p.starts_with(root))
        {
            out.insert(path.clone(), node.clone());
        }
    }
    out
}

pub(super) struct Plan {
    selected: Tree,
    files: BTreeSet<PathBuf>,
    changed: Vec<PathBuf>,
}

pub(super) fn plan(base: &Tree, tree: &Tree) -> Option<Plan> {
    if tree.len() < MIN_NODES || tree.values().any(|n| matches!(n, Node::Link(_))) {
        return None;
    }
    let mut diff = compare(base, tree);
    if diff.structural || diff.paths.len() > tree.len() / 4 {
        return None;
    }
    // Deleted files have no payload. The new manifest omits their paths.
    diff.roots.retain(|p| tree.contains_key(p));
    Some(Plan {
        selected: subset(tree, &diff.roots),
        files: diff.roots,
        changed: diff.paths,
    })
}

fn reference(dir: &Path, name: &str, id: u64) -> Result<Option<u64>> {
    let path = dir.join(name);
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => {
            other?;
        }
    }
    let n: u64 = serde_json::from_slice(&metadata_bytes(&path)?)?;
    ensure!(n > 0 && n < id, "invalid checkpoint reference");
    Ok(Some(n))
}

impl Workspace {
    // Exact reuse points directly at a payload owner. A patch owner points
    // directly at a full checkpoint. No recursive resolution or path input.
    pub(super) fn owner(&self, id: u64) -> Result<u64> {
        let dir = self.store.join(id.to_string());
        private_dir(&dir, false)?;
        let owner = reference(&dir, "base", id)?.unwrap_or(id);
        let target = self.store.join(owner.to_string());
        private_dir(&target, false)?;
        ensure!(
            reference(&target, "base", owner)?.is_none(),
            "chained checkpoint reference"
        );
        Ok(owner)
    }

    pub(super) fn full_data(&self, owner: u64, log: &[StepRecord]) -> Result<VerifiedBase> {
        let dir = self.store.join(owner.to_string());
        let base = reference(&dir, "parent", owner)?.unwrap_or(owner);
        let root = self.store.join(base.to_string());
        private_dir(&root, false)?;
        ensure!(
            reference(&root, "base", base)?.is_none()
                && reference(&root, "parent", base)?.is_none(),
            "expected a full checkpoint"
        );
        let event = log
            .iter()
            .find(|r| r.step_id == base && r.action.is_some() && r.snapshot_id == base)
            .context("missing base record")?;
        if Payload::is_packed(&root)? {
            let bytes = metadata_bytes(&root.join("manifest.json"))?;
            ensure!(
                hex_digest(Sha256::digest(&bytes).into())? == event.manifest_sha256,
                "base manifest corrupted"
            );
            let (index, tree) = if bytes.starts_with(b"[{") {
                let (header, tree): (merkle::Index, Tree) = serde_json::from_slice(&bytes)?;
                (Some(header), tree)
            } else {
                (None, serde_json::from_slice(&bytes)?)
            };
            ensure!(merkle::full(&tree)? == bytes, "invalid packed manifest");
            let data = Payload::packed(&root, &tree)?;
            return Ok(VerifiedBase {
                id: base,
                data,
                tree,
                index,
            });
        }
        let data = Payload::directory(root.join("data"));
        let tree = scan(&data.dir, false)?;
        let index =
            merkle::checked_base(&root.join("manifest.json"), &tree, &event.manifest_sha256)?;
        Ok(VerifiedBase {
            id: base,
            data,
            tree,
            index,
        })
    }

    pub(super) fn read_payload(
        &self,
        id: u64,
        bytes: &[u8],
        log: &[StepRecord],
    ) -> Result<(Tree, Payload, Option<Patch>)> {
        if bytes.starts_with(b"[\"") {
            let owner = self.owner(id)?;
            let dir = self.store.join(owner.to_string());
            let parent = reference(&dir, "parent", owner)?.context("missing delta parent")?;
            let VerifiedBase {
                id: base_id,
                data,
                tree: base,
                index,
            } = self.full_data(owner, log)?;
            ensure!(base_id == parent, "changed delta parent");
            let (tree, files) = merkle::apply(bytes, parent, index, base)?;
            let patch = Patch {
                dir: dir.join("patch"),
                files,
            };
            let selected = subset(&tree, &patch.files);
            ensure!(
                verify_tree(&patch.dir, ScanMode::Stored, &selected)?,
                "incremental patch SHA-256 mismatch"
            );
            return Ok((tree, data, Some(patch)));
        }
        let tree: Tree = if bytes.starts_with(b"[{") {
            let (_, tree): (merkle::Index, Tree) = serde_json::from_slice(bytes)?;
            ensure!(merkle::full(&tree)? == bytes, "invalid Merkle full index");
            tree
        } else {
            serde_json::from_slice(bytes)?
        };
        let (data, patch) = self.verify_with_base(id, &tree, log, None)?;
        Ok((tree, data, patch))
    }

    pub(super) fn verify_with_base(
        &self,
        id: u64,
        tree: &Tree,
        log: &[StepRecord],
        prefetched: Option<VerifiedBase>,
    ) -> Result<(Payload, Option<Patch>)> {
        let owner = self.owner(id)?;
        let dir = self.store.join(owner.to_string());
        let parent = reference(&dir, "parent", owner)?;
        let cached = prefetched.filter(|b| b.id == parent.unwrap_or(owner));
        if parent.is_none() {
            if let Some(base) = cached {
                ensure!(base.tree == *tree, "snapshot SHA-256 mismatch");
                return Ok((base.data, None));
            }
            if Payload::is_packed(&dir)? {
                return Ok((Payload::packed(&dir, tree)?, None));
            }
            let data = Payload::directory(dir.join("data"));
            ensure!(
                verify_tree(&data.dir, ScanMode::Stored, tree)?,
                "snapshot SHA-256 mismatch"
            );
            return Ok((data, None));
        }
        let VerifiedBase {
            data, tree: base, ..
        } = match cached {
            Some(base) => base,
            None => self.full_data(owner, log)?,
        };
        let Plan {
            selected, files, ..
        } = plan(&base, tree).context("invalid incremental manifest")?;
        let patch = Patch {
            dir: dir.join("patch"),
            files,
        };
        ensure!(
            scan(&patch.dir, false)? == selected,
            "incremental patch SHA-256 mismatch"
        );
        Ok((data, Some(patch)))
    }
}

impl Plan {
    pub(super) fn encode(&self, tree: &Tree, base: &mut VerifiedBase) -> Result<Vec<u8>> {
        if !self.changed.is_empty() {
            if let Some(index) = base.index.take() {
                return merkle::delta(base.id, index, tree, &self.changed);
            }
        }
        // A legacy base continues using complete manifests until the next
        // new full checkpoint. Its ledger entries stay byte-for-byte intact.
        if base.index.is_none() {
            return Ok(serde_json::to_vec(tree)?);
        }
        merkle::full(tree)
    }

    pub(super) fn stage(
        self,
        root: &Path,
        temp: &Path,
        dest: &Path,
        base: VerifiedBase,
    ) -> Result<(Payload, Patch, bool)> {
        let VerifiedBase {
            id: parent, data, ..
        } = base;
        let cow = materialize(root, None, &temp.join("patch"), &self.selected, true)?;
        save_meta(&temp.join("parent"), &serde_json::to_vec(&parent)?)?;
        Ok((
            data,
            Patch {
                dir: dest.join("patch"),
                files: self.files,
            },
            cow,
        ))
    }
}
