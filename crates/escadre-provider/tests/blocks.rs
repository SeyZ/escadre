use escadre_provider::{
    BlockSyntax, Error, block_id, read_block, remove_block, split_block_id, write_block,
};

const HASH: BlockSyntax = BlockSyntax { comment: "#" };
const TRUST: &str = "[projects.\"/w\"]\ntrust_level = \"trusted\"\n";
const BLOCK: &str = "# BEGIN escadre:reviewer\n[projects.\"/w\"]\ntrust_level = \"trusted\"\n# END escadre:reviewer\n";

#[test]
fn writes_just_the_block_into_a_missing_or_empty_file() {
    assert_eq!(
        write_block(None, "reviewer", TRUST, &HASH),
        Ok(BLOCK.into())
    );
    assert_eq!(
        write_block(Some(""), "reviewer", TRUST, &HASH),
        Ok(BLOCK.into())
    );
}

#[test]
fn appends_the_block_after_one_blank_line() {
    assert_eq!(
        write_block(Some("model = \"o3\"\n"), "reviewer", TRUST, &HASH),
        Ok(format!("model = \"o3\"\n\n{BLOCK}"))
    );
    assert_eq!(
        write_block(Some("model = \"o3\""), "reviewer", TRUST, &HASH),
        Ok(format!("model = \"o3\"\n\n{BLOCK}"))
    );
}

#[test]
fn replaces_the_block_in_place_and_leaves_the_rest_alone() {
    let text = format!(
        "a = 1\n\n{BLOCK}\n# BEGIN escadre:reviewer-2\nx = 1\n# END escadre:reviewer-2\n\n[tui]\n"
    );
    assert_eq!(
        write_block(Some(&text), "reviewer", "[projects.\"/v\"]\n", &HASH),
        Ok("a = 1\n\n# BEGIN escadre:reviewer\n[projects.\"/v\"]\n# END escadre:reviewer\n\n# BEGIN escadre:reviewer-2\nx = 1\n# END escadre:reviewer-2\n\n[tui]\n".into())
    );
}

#[test]
fn reads_only_the_named_block() {
    let text = format!("a = 1\n\n{BLOCK}\n# BEGIN escadre:triager\nx = 1\n# END escadre:triager\n");
    assert_eq!(
        read_block(Some(&text), "reviewer", &HASH),
        Ok(Some(TRUST.into()))
    );
    assert_eq!(
        read_block(Some(&text), "triager", &HASH),
        Ok(Some("x = 1\n".into()))
    );
    assert_eq!(read_block(Some(&text), "review", &HASH), Ok(None));
    assert_eq!(read_block(None, "reviewer", &HASH), Ok(None));
    let crlf = "# BEGIN escadre:reviewer  \r\nx = 1\r\n# END escadre:reviewer\r\n";
    assert_eq!(
        read_block(Some(crlf), "reviewer", &HASH),
        Ok(Some("x = 1\r\n".into()))
    );
}

#[test]
fn removes_the_block_and_the_blank_line_before_it() {
    assert_eq!(
        remove_block(Some(&format!("a = 1\n\n{BLOCK}[tui]\n")), "reviewer", &HASH),
        Ok(Some("a = 1\n[tui]\n".into()))
    );
    assert_eq!(
        remove_block(Some(&format!("a = 1\n{BLOCK}")), "reviewer", &HASH),
        Ok(Some("a = 1\n".into()))
    );
    assert_eq!(remove_block(Some(BLOCK), "reviewer", &HASH), Ok(None));
    assert_eq!(
        remove_block(Some(&format!("\n  \n{BLOCK}\n")), "reviewer", &HASH),
        Ok(None)
    );
    assert_eq!(
        remove_block(Some("a = 1\n"), "reviewer", &HASH),
        Ok(Some("a = 1\n".into()))
    );
    assert_eq!(remove_block(None, "reviewer", &HASH), Ok(None));
}

#[test]
fn restores_your_file_when_the_block_goes() {
    for original in [
        "model = \"o3\"\n",
        "model = \"o3\"\n\n\n",
        "[tui]\n# mine\n",
    ] {
        let written = write_block(Some(original), "reviewer", TRUST, &HASH).unwrap();
        assert_eq!(
            remove_block(Some(&written), "reviewer", &HASH),
            Ok(Some(original.into()))
        );
    }
}

#[test]
fn refuses_a_block_without_an_end_line() {
    let broken = "a = 1\n# BEGIN escadre:reviewer\n[projects.\"/w\"]\n";
    let error = Error::Message("reviewer block in this file has no END line".into());
    assert_eq!(
        read_block(Some(broken), "reviewer", &HASH),
        Err(error.clone())
    );
    assert_eq!(
        write_block(Some(broken), "reviewer", TRUST, &HASH),
        Err(error.clone())
    );
    assert_eq!(remove_block(Some(broken), "reviewer", &HASH), Err(error));
    assert_eq!(read_block(Some(broken), "triager", &HASH), Ok(None));
}

#[test]
fn writes_markers_with_the_syntaxs_comment() {
    assert_eq!(
        write_block(None, "x", "a: 1", &BlockSyntax { comment: "//" }),
        Ok("// BEGIN escadre:x\na: 1\n// END escadre:x\n".into())
    );
}

#[test]
fn names_block_resources() {
    let id = "file:/home/me/.codex/config.toml#escadre:reviewer";
    assert_eq!(block_id("/home/me/.codex/config.toml", "reviewer"), id);
    assert_eq!(
        split_block_id(id),
        Some(("/home/me/.codex/config.toml", "reviewer"))
    );
    assert_eq!(split_block_id("file:/home/me/ws/AGENTS.md"), None);
    assert_eq!(split_block_id("mem:/x#escadre:reviewer"), None);
}
