//! Versioned Merkle manifests. Legacy manifests are JSON objects. A full
//! index is [header, tree], a delta is ["delta-v1", parent, root, edits].
//! All variants are covered by the ledger's SHA-256 of the exact bytes.
use super::*;

const PAGES: usize = 256;
const VERSION: &str = "delta-v1";
type Edits = BTreeMap<PathBuf, Option<Node>>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    pages_v1: Vec<String>,
}

// This is only a stable partition function. Both the path and the entire
// node are authenticated inside the SHA-256 leaf, including on collisions.
fn page(path: &Path) -> usize {
    path.as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0x811c9dc5u32, |h, b| {
            (h ^ u32::from(*b)).wrapping_mul(0x01000193)
        }) as usize
        % PAGES
}

impl Index {
    fn new(tree: &Tree) -> Result<Self> {
        let mut index = Self {
            pages_v1: vec![String::new(); PAGES],
        };
        index.refresh(tree, &[true; PAGES])?;
        Ok(index)
    }

    fn refresh(&mut self, tree: &Tree, dirty: &[bool; PAGES]) -> Result<()> {
        ensure!(self.pages_v1.len() == PAGES, "invalid Merkle index");
        let mut pages = vec![Vec::new(); PAGES];
        for (path, node) in tree {
            let i = page(path);
            if dirty[i] {
                pages[i].push((path, node));
            }
        }
        for (i, entries) in pages.into_iter().enumerate() {
            if dirty[i] {
                let mut hash = Sha256::new();
                hash.update(b"ghost-page-v1");
                hash.update([i as u8]);
                hash.update(serde_json::to_vec(&entries)?);
                self.pages_v1[i] = format!("{:x}", hash.finalize());
            }
        }
        Ok(())
    }

    fn updated_root(&mut self, tree: &Tree, edits: &Edits) -> Result<String> {
        let mut dirty = [false; PAGES];
        for path in edits.keys() {
            dirty[page(path)] = true;
        }
        self.refresh(tree, &dirty)?;
        let mut hash = Sha256::new();
        hash.update(b"ghost-root-v1");
        for leaf in &self.pages_v1 {
            ensure!(leaf.len() == 64, "invalid Merkle leaf");
            hash.update(leaf.as_bytes());
        }
        Ok(format!("{:x}", hash.finalize()))
    }
}

pub(super) fn full(tree: &Tree) -> Result<Vec<u8>> {
    if tree.len() >= incremental::MIN_NODES && !tree.values().any(|n| matches!(n, Node::Link(_))) {
        let bytes = serde_json::to_vec(&(Index::new(tree)?, tree))?;
        if bytes.len() <= MAX_INDEX {
            return Ok(bytes);
        }
    }
    Ok(serde_json::to_vec(tree)?)
}

// Authenticate the cached pages and the freshly scanned contents together.
// No on-disk hash can substitute for a regular-file read.
pub(super) fn checked_base(path: &Path, tree: &Tree, digest: &str) -> Result<Option<Index>> {
    let bytes = metadata_bytes(path)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == digest,
        "base manifest corrupted"
    );
    let (index, encoded) = if bytes.starts_with(b"[{") {
        // Only decode the small header. The canonical re-encoding below
        // checks the full body against the fresh scan, including its length.
        let header = Index::deserialize(&mut serde_json::Deserializer::from_slice(&bytes[1..]))?;
        let encoded = serde_json::to_vec(&(&header, tree))?;
        (Some(header), encoded)
    } else {
        (None, serde_json::to_vec(tree)?)
    };
    ensure!(encoded == bytes, "incremental base SHA-256 mismatch");
    Ok(index)
}

pub(super) fn delta(
    parent: u64,
    mut index: Index,
    tree: &Tree,
    changed: &[PathBuf],
) -> Result<Vec<u8>> {
    let edits: Edits = changed
        .iter()
        .map(|p| (p.clone(), tree.get(p).cloned()))
        .collect();
    let root = index.updated_root(tree, &edits)?;
    Ok(serde_json::to_vec(&(VERSION, parent, root, edits))?)
}

// Apply only to a verified in-memory map. The caller compares the entire
// selected payload to a fresh no-follow scan before using any edit path.
pub(super) fn apply(
    bytes: &[u8],
    parent: u64,
    index: Option<Index>,
    mut tree: Tree,
) -> Result<(Tree, BTreeSet<PathBuf>)> {
    let (version, id, root, edits): (String, u64, String, Edits) = serde_json::from_slice(bytes)?;
    ensure!(
        version == VERSION && id == parent && !edits.is_empty(),
        "invalid Merkle parent or version"
    );
    ensure!(
        serde_json::to_vec(&(&version, id, &root, &edits))? == bytes,
        "noncanonical Merkle delta"
    );
    let mut index = index.context("missing Merkle base")?;
    let mut files = BTreeSet::new();
    for (p, node) in &edits {
        ensure!(
            !p.as_os_str().is_empty()
                && p.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && !ghost_core::reserved(p),
            "invalid Merkle edit path"
        );
        let dir = p.parent().context("missing edit parent")?;
        ensure!(
            dir.as_os_str().is_empty() || matches!(tree.get(dir), Some(Node::Dir(_))),
            "unknown edit directory"
        );
        let old = tree.get(p);
        ensure!(
            matches!(old, None | Some(Node::File(..))) && old != node.as_ref(),
            "invalid Merkle edit"
        );
        match node {
            Some(n @ Node::File(..)) => {
                tree.insert(p.clone(), n.clone());
                files.insert(p.clone());
            }
            None => {
                tree.remove(p);
            }
            _ => bail!("structural Merkle edit"),
        }
    }
    ensure!(
        (incremental::MIN_NODES..=MAX_NODES).contains(&tree.len()) && edits.len() <= tree.len() / 4,
        "invalid Merkle delta size"
    );
    let mut total = 0u64;
    for node in tree.values() {
        if let Node::File(_, _, len) = node {
            ensure!(*len <= MAX_BYTES - total, "snapshot limit is 2 GiB");
            total += len;
        }
    }
    ensure!(
        index.updated_root(&tree, &edits)? == root,
        "Merkle root mismatch"
    );
    Ok((tree, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Tree {
        let mut tree = Tree::new();
        tree.insert("src".into(), Node::Dir(0o755));
        for i in 0..1024 {
            tree.insert(
                format!("src/{i}").into(),
                Node::File(format!("{i:064x}"), 0o644, 1),
            );
        }
        tree
    }

    #[test]
    fn incremental_pages_match_full_rebuild_with_collisions() -> Result<()> {
        let base = fixture();
        let mut next = base.clone();
        let key = PathBuf::from("src/7");
        let sibling = base
            .keys()
            .find(|p| **p != key && page(p) == page(&key) && matches!(base[*p], Node::File(..)))
            .context("expected shared page")?;
        next.remove(sibling);
        next.insert(key.clone(), Node::File(format!("{:064x}", 7), 0o755, 1));
        next.insert("src/đổi".into(), Node::File("b".repeat(64), 0o644, 12));
        let changed = changes(&base, &next);
        let bytes = delta(1, Index::new(&base)?, &next, &changed)?;
        let (_, _, root, edits): (String, u64, String, Edits) = serde_json::from_slice(&bytes)?;
        assert_eq!(edits.len(), 3);
        let mut index = Index::new(&base)?;
        let previous = index.pages_v1.clone();
        assert_eq!(index.updated_root(&next, &edits)?, root);
        assert_eq!(index.pages_v1, Index::new(&next)?.pages_v1);
        let dirty: BTreeSet<_> = changed.iter().map(|p| page(p)).collect();
        for (i, old) in previous.iter().enumerate() {
            assert_eq!(old != &index.pages_v1[i], dirty.contains(&i));
        }
        let (rebuilt, files) = apply(&bytes, 1, Some(Index::new(&base)?), base)?;
        assert!(rebuilt == next);
        assert_eq!(files.len(), 2);
        Ok(())
    }

    #[test]
    fn rejects_wrong_root_base_version_paths_and_invalid_deletions() -> Result<()> {
        let base = fixture();
        let mut next = base.clone();
        next.remove(Path::new("src/3"));
        let bytes = delta(1, Index::new(&base)?, &next, &changes(&base, &next))?;
        let check = |bytes: &[u8]| apply(bytes, 1, Some(Index::new(&base)?), base.clone());
        let json: serde_json::Value = serde_json::from_slice(&bytes)?;
        for (at, bad) in [
            (0, serde_json::json!("delta-v2")),
            (1, serde_json::json!(2)),
            (2, serde_json::json!("0".repeat(64))),
        ] {
            let mut damaged = json.clone();
            damaged[at] = bad;
            assert!(check(&serde_json::to_vec(&damaged)?).is_err());
        }
        for path in [
            "../outside",
            "/absolute",
            "src/.env",
            "src",
            "missing",
            "src/../3",
        ] {
            let mut damaged = json.clone();
            damaged[3] = serde_json::json!({(path):null});
            assert!(check(&serde_json::to_vec(&damaged)?).is_err());
        }
        assert!(apply(&bytes, 1, None, base.clone()).is_err());
        Ok(())
    }

    #[test]
    fn legacy_and_indexed_bases_bind_every_file_to_ledger() -> Result<()> {
        let t = TempDir::new()?;
        let path = t.path().canonicalize()?.join("manifest.json");
        save_meta(&path, b"")?;
        let base = fixture();
        for (indexed, bytes) in [(false, serde_json::to_vec(&base)?), (true, full(&base)?)] {
            fs::write(&path, &bytes)?;
            let digest = format!("{:x}", Sha256::digest(&bytes));
            assert_eq!(checked_base(&path, &base, &digest)?.is_some(), indexed);
            let mut altered = base.clone();
            altered.remove(Path::new("src/99"));
            assert!(checked_base(&path, &altered, &digest).is_err());
            let mut corrupted = bytes;
            corrupted[32] ^= 1;
            fs::write(&path, corrupted)?;
            assert!(checked_base(&path, &base, &digest).is_err());
        }
        Ok(())
    }
}
