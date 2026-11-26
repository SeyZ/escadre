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
        JailedFs::new(&[self.path("root")], None)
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
    let fs = JailedFs::new(&[link.to_string_lossy()], None);
    let real = std::fs::canonicalize(t.path("root")).unwrap();
    // The link, the real path, and the real directory as the temp dir spells it (on macOS,
    // `/var/...` for `/private/var/...`): a path counts by where it really leads.
    let spelled = Path::new(&t.path("root")).join("AGENTS.md");
    for path in [link.join("AGENTS.md"), real.join("AGENTS.md"), spelled] {
        assert_eq!(
            fs.read(&path.to_string_lossy()),
            Ok(Some("mine\n".into())),
            "{}",
            path.display()
        );
    }
    // An empty or relative entry is no root.
    let fs = JailedFs::new(&["", "root"], None);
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

#[test]
fn follows_a_symlink_before_the_dot_dot_after_it() {
    let t = Tree::new();
    let fs = t.jail();
    // `root/link/..` is `other`, not `root`: the kernel resolves `..` after the link.
    std::fs::create_dir_all(t.path("other/deep/inner")).unwrap();
    std::fs::write(t.path("other/deep/secret.md"), "theirs\n").unwrap();
    std::os::unix::fs::symlink(t.path("other/deep/inner"), t.path("root/link")).unwrap();
    let secret = t.path("root/link/../secret.md");
    assert_eq!(fs.read(&secret), Err(outside("read", &secret)));
    assert_eq!(fs.exists(&secret), Err(outside("check", &secret)));
    let planted = t.path("root/link/../planted.md");
    assert_eq!(fs.write(&planted, "x\n"), Err(outside("write", &planted)));
    assert_eq!(
        fs.write_private(&planted, "x\n"),
        Err(outside("write", &planted))
    );
    assert!(!Path::new(&t.path("other/deep/planted.md")).exists());
    // A `..` that stays under the root still works.
    std::fs::create_dir(t.path("root/sub")).unwrap();
    assert_eq!(
        fs.read(&t.path("root/sub/../AGENTS.md")),
        Ok(Some("mine\n".into()))
    );
}

#[test]
fn follows_a_dangling_symlink_to_where_it_would_write() {
    let t = Tree::new();
    let fs = t.jail();
    std::os::unix::fs::symlink(t.path("other/created.md"), t.path("root/dangling")).unwrap();
    std::os::unix::fs::symlink("../other/missing/x.md", t.path("root/relative")).unwrap();
    for path in [t.path("root/dangling"), t.path("root/relative")] {
        assert_eq!(fs.write(&path, "x\n"), Err(outside("write", &path)));
        assert_eq!(fs.read(&path), Err(outside("read", &path)));
    }
    assert!(!Path::new(&t.path("other/created.md")).exists());
    assert!(!Path::new(&t.path("other/missing")).exists());
    // A dangling link that points under the root is allowed, and replaced by the write.
    std::os::unix::fs::symlink(t.path("root/later.md"), t.path("root/inside")).unwrap();
    fs.write(&t.path("root/inside"), "x\n").unwrap();
    assert_eq!(fs.read(&t.path("root/inside")), Ok(Some("x\n".into())));
    assert!(!Path::new(&t.path("root/later.md")).exists());
    // A relative link counts from where it stands.
    std::os::unix::fs::symlink("sub/new.md", t.path("root/relative-inside")).unwrap();
    std::fs::create_dir(t.path("root/sub")).unwrap();
    fs.write(&t.path("root/relative-inside"), "y\n").unwrap();
    assert_eq!(
        fs.read(&t.path("root/relative-inside")),
        Ok(Some("y\n".into()))
    );
    assert!(!Path::new(&t.path("root/sub/new.md")).exists());
}

#[test]
fn refuses_a_loop_of_symlinks_at_once() {
    let t = Tree::new();
    std::os::unix::fs::symlink(t.path("root/b"), t.path("root/a")).unwrap();
    std::os::unix::fs::symlink("a", t.path("root/b")).unwrap();
    let looped = t.path("root/a");
    let deeper = t.path("root/b/x.md");
    // On another thread, so a jail that follows the loop forever fails here instead of hanging.
    let (sent, got) = std::sync::mpsc::channel();
    let (path, inner) = (looped.clone(), deeper.clone());
    std::thread::spawn(move || {
        let fs = JailedFs::new(&[t.path("root")], None);
        let _ = sent.send((fs.read(&path), fs.write(&inner, "x\n"), t));
    });
    let (read, write, _t) = got
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the jail answers a loop of symlinks within 10 seconds");
    assert_eq!(read, Err(outside("read", &looped)));
    assert_eq!(write, Err(outside("write", &deeper)));
}

#[test]
fn refuses_everything_when_a_root_is_inside_the_home() {
    // A fake layout: a checkout under a user's home, its example given as a root.
    let t = Tree::new();
    let home = t.path("fakeuser");
    let example = t.path("fakeuser/workspace/escadre/examples/basic");
    std::fs::create_dir_all(&example).unwrap();
    std::fs::create_dir_all(t.path("fakeuser/.codex")).unwrap();
    std::fs::write(t.path("fakeuser/.codex/config.toml"), "model = \"o3\"\n").unwrap();
    std::fs::write(Path::new(&example).join("AGENTS.md"), "example\n").unwrap();
    let fs = JailedFs::new(&[example.as_str(), &t.path("root")], Some(&home));
    let refused = |verb: &str, path: &str| {
        Error::Message(format!(
            "can't {verb} {path}: ESCADRE_TEST_FS_ROOTS holds {example}, inside HOME {home}"
        ))
    };
    let config = t.path("fakeuser/.codex/config.toml");
    assert_eq!(fs.read(&config), Err(refused("read", &config)));
    // Fails closed: even what's under a root is refused.
    let agents = t.path("root/AGENTS.md");
    assert_eq!(fs.read(&agents), Err(refused("read", &agents)));
    assert_eq!(fs.write(&agents, "x\n"), Err(refused("write", &agents)));
    assert_eq!(std::fs::read_to_string(&agents).unwrap(), "mine\n");
    // The home itself, and a root beside it, are fine.
    let fs = JailedFs::new(&[home.as_str(), &t.path("root")], Some(&home));
    assert_eq!(fs.read(&agents), Ok(Some("mine\n".into())));
}

#[test]
fn refuses_everything_when_a_root_holds_the_home() {
    // The tree's base holds both the root and the home, so a root at the base (or above it)
    // would open the home's files.
    let t = Tree::new();
    let home = t.path("fakeuser");
    std::fs::create_dir_all(t.path("fakeuser/.ssh")).unwrap();
    std::fs::write(t.path("fakeuser/.ssh/id"), "not yours\n").unwrap();
    let key = t.path("fakeuser/.ssh/id");
    for wide in [t.base.path().to_string_lossy().into_owned(), "/".into()] {
        let fs = JailedFs::new(&[wide.as_str(), &t.path("root")], Some(&home));
        let refused = |verb: &str, path: &str| {
            Error::Message(format!(
                "can't {verb} {path}: ESCADRE_TEST_FS_ROOTS holds {wide}, which holds HOME {home}"
            ))
        };
        assert_eq!(fs.read(&key), Err(refused("read", &key)));
        let agents = t.path("root/AGENTS.md");
        assert_eq!(fs.write(&agents, "x\n"), Err(refused("write", &agents)));
    }
    assert_eq!(
        std::fs::read_to_string(t.path("root/AGENTS.md")).unwrap(),
        "mine\n"
    );
}

#[test]
fn resolves_a_relative_symlink_from_the_directory_it_stands_in() {
    let t = Tree::new();
    let fs = t.jail();
    std::fs::create_dir_all(t.path("root/dir")).unwrap();
    std::fs::create_dir_all(t.path("root/kept")).unwrap();
    std::fs::create_dir_all(t.path("outside")).unwrap();
    std::fs::write(t.path("outside/x.md"), "theirs\n").unwrap();
    // `root/dir/out` leads to `outside/x.md`: `../..` counts from `root/dir`.
    std::os::unix::fs::symlink("../../outside/x.md", t.path("root/dir/out")).unwrap();
    let out = t.path("root/dir/out");
    assert_eq!(fs.read(&out), Err(outside("read", &out)));
    assert_eq!(fs.write(&out, "x\n"), Err(outside("write", &out)));
    assert_eq!(
        std::fs::read_to_string(t.path("outside/x.md")).unwrap(),
        "theirs\n"
    );
    // `root/dir/in` leads to `root/kept/notes.md`, which stays under the root.
    std::os::unix::fs::symlink("../kept/notes.md", t.path("root/dir/in")).unwrap();
    let inside = t.path("root/dir/in");
    fs.write(&inside, "kept\n").unwrap();
    assert_eq!(fs.read(&inside), Ok(Some("kept\n".into())));
    // The write replaced the link, so its target was never created.
    assert!(!Path::new(&t.path("root/kept/notes.md")).exists());
}
