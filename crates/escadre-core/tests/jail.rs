//! The read jail of debug builds (M8 spec §13): `JailedFs` fails every access outside its roots
//! with an error naming the path, except the reads `inspect`'s ancestor walks make.
#![cfg(debug_assertions)]

use std::path::Path;

use escadre_core::JailedFs;
use escadre_provider::{DirEntry, EntryKind, Error, FileSystem};
use tempfile::TempDir;

/// `base/root` is the root, so `base` is one of its ancestors.
struct Tree {
    base: TempDir,
}

impl Tree {
    fn new() -> Tree {
        // Not `.tmp…`: the walk rules treat a dot directory apart.
        let base = tempfile::Builder::new().prefix("jail").tempdir().unwrap();
        for (path, content) in [
            ("root/AGENTS.md", "mine\n"),
            ("GEMINI.md", "an ancestor's\n"),
            (".opencode/opencode.json", "{}\n"),
            (".opencode/agent/review.md", "deeper\n"),
            ("other/notes.md", "elsewhere\n"),
        ] {
            let path = base.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        std::fs::create_dir(base.path().join(".git")).unwrap();
        Tree { base }
    }

    fn path(&self, relative: &str) -> String {
        self.base
            .path()
            .join(relative)
            .to_string_lossy()
            .into_owned()
    }

    fn jail(&self) -> JailedFs {
        JailedFs::new(&[self.path("root")])
    }
}

fn outside(verb: &str, path: &str) -> Error {
    Error::Message(format!(
        "can't {verb} {path}: it's outside ESCADRE_TEST_FS_ROOTS"
    ))
}

#[test]
fn reads_writes_and_removes_anything_under_a_root() {
    let t = Tree::new();
    let fs = t.jail();
    let agents = t.path("root/AGENTS.md");
    assert_eq!(fs.read(&agents), Ok(Some("mine\n".into())));
    assert_eq!(fs.exists(&agents), Ok(true));
    assert_eq!(
        fs.list_dir(&t.path("root")),
        Ok(Some(vec!["AGENTS.md".into()]))
    );
    assert_eq!(
        fs.entries(&t.path("root")),
        Ok(Some(vec![DirEntry::new("AGENTS.md", EntryKind::File)]))
    );
    let settings = t.path("root/.gemini/settings.json");
    fs.write(&settings, "{}\n").unwrap();
    assert_eq!(fs.read(&settings), Ok(Some("{}\n".into())));
    fs.write_private(&t.path("root/.kimi-code/mcp.json"), "{}\n")
        .unwrap();
    fs.remove(&settings, Some(&t.path("root"))).unwrap();
    assert!(!Path::new(&t.path("root/.gemini")).exists());
}

#[test]
fn reads_where_inspect_walks_up_from_a_root() {
    let t = Tree::new();
    let fs = t.jail();
    // An ancestor of the root, and entries directly in it.
    assert!(fs.list_dir(&t.path("")).unwrap().is_some());
    assert_eq!(
        fs.read(&t.path("GEMINI.md")),
        Ok(Some("an ancestor's\n".into()))
    );
    assert_eq!(fs.exists(&t.path(".git")), Ok(true));
    assert_eq!(fs.exists(&t.path("other")), Ok(true));
    // Entries directly in a dot directory of an ancestor.
    assert_eq!(
        fs.read(&t.path(".opencode/opencode.json")),
        Ok(Some("{}\n".into()))
    );
    assert_eq!(
        fs.list_dir(&t.path(".opencode/agent")),
        Ok(Some(vec!["review.md".into()]))
    );
}

#[test]
fn fails_every_other_read_naming_the_path() {
    let t = Tree::new();
    let fs = t.jail();
    let deeper = t.path(".opencode/agent/review.md");
    assert_eq!(fs.read(&deeper), Err(outside("read", &deeper)));
    let notes = t.path("other/notes.md");
    assert_eq!(fs.read(&notes), Err(outside("read", &notes)));
    assert_eq!(fs.exists(&notes), Err(outside("check", &notes)));
    let elsewhere = t.path("other/drafts");
    assert_eq!(fs.list_dir(&elsewhere), Err(outside("list", &elsewhere)));
    assert_eq!(fs.entries(&elsewhere), Err(outside("list", &elsewhere)));
    // `..` can't climb out of a root, and a relative path is under none.
    let climbed = t.path("root/../other/notes.md");
    assert_eq!(fs.read(&climbed), Err(outside("read", &climbed)));
    assert_eq!(
        fs.read("root/AGENTS.md"),
        Err(outside("read", "root/AGENTS.md"))
    );
}

#[test]
fn fails_writes_and_removes_outside_the_roots() {
    let t = Tree::new();
    let fs = t.jail();
    let gemini = t.path("GEMINI.md");
    assert_eq!(fs.write(&gemini, "x\n"), Err(outside("write", &gemini)));
    let opencode = t.path(".opencode/opencode.json");
    assert_eq!(
        fs.write_private(&opencode, "x\n"),
        Err(outside("write", &opencode))
    );
    assert_eq!(fs.remove(&gemini, None), Err(outside("remove", &gemini)));
    let created = t.path("new.md");
    assert_eq!(fs.write(&created, "x\n"), Err(outside("write", &created)));
    // Pruning past the root is a remove outside it too.
    let agents = t.path("root/AGENTS.md");
    assert_eq!(
        fs.remove(&agents, Some(&t.path(""))),
        Err(outside("remove", &t.path("")))
    );
    assert_eq!(std::fs::read_to_string(&gemini).unwrap(), "an ancestor's\n");
    assert_eq!(std::fs::read_to_string(&opencode).unwrap(), "{}\n");
    assert_eq!(std::fs::read_to_string(&agents).unwrap(), "mine\n");
    assert!(!Path::new(&created).exists());
}

#[test]
fn counts_a_root_both_as_given_and_with_its_symlinks_resolved() {
    let t = Tree::new();
    let links = TempDir::new().unwrap();
    let link = links.path().join("ws");
    std::os::unix::fs::symlink(t.path("root"), &link).unwrap();
    let fs = JailedFs::new(&[link.to_string_lossy()]);
    let real = std::fs::canonicalize(t.path("root")).unwrap();
    for path in [link.join("AGENTS.md"), real.join("AGENTS.md")] {
        assert_eq!(
            fs.read(&path.to_string_lossy()),
            Ok(Some("mine\n".into())),
            "{}",
            path.display()
        );
    }
    // An empty or relative entry is no root.
    let fs = JailedFs::new(&["", "root"]);
    let agents = real.join("AGENTS.md").to_string_lossy().into_owned();
    assert_eq!(fs.read(&agents), Err(outside("read", &agents)));
}

#[test]
fn fails_a_path_whose_symlinks_lead_out_of_the_roots() {
    let t = Tree::new();
    let fs = t.jail();
    std::os::unix::fs::symlink(t.path("other"), t.path("root/other")).unwrap();
    std::os::unix::fs::symlink(t.path("other/notes.md"), t.path("root/notes.md")).unwrap();
    std::os::unix::fs::symlink(t.path("root/AGENTS.md"), t.path("root/mine.md")).unwrap();
    for path in [t.path("root/notes.md"), t.path("root/other/notes.md")] {
        assert_eq!(fs.read(&path), Err(outside("read", &path)));
    }
    // A file that isn't there yet, through a link to a directory outside.
    let created = t.path("root/other/new.md");
    assert_eq!(fs.write(&created, "x\n"), Err(outside("write", &created)));
    assert!(!Path::new(&t.path("other/new.md")).exists());
    // A link that stays under the root is followed.
    assert_eq!(fs.read(&t.path("root/mine.md")), Ok(Some("mine\n".into())));
}
