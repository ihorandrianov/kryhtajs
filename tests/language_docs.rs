//! Keeps the programs in the documents true. The word after the language of a
//! code block says what must happen to it:
//!
//! - `vuzol` runs.
//! - `vuzol,no_run` passes the checker. It needs a host or writes a snapshot.
//! - `vuzol,refused` does not pass, with the error in the `text` block after it.
//! - `vuzol,ignore` is not a whole program.

use vuzol::{JSError, Runtime};

struct Block {
    /// The text after the opening fence.
    kind: String,
    line: usize,
    text: String,
}

fn blocks(document: &str) -> Vec<Block> {
    let mut blocks = vec![];
    let mut open = None::<Block>;
    for (index, line) in document.lines().enumerate() {
        match (line.strip_prefix("```"), &mut open) {
            (Some(""), Some(_)) => blocks.extend(open.take()),
            (Some(kind), None) => {
                open = Some(Block {
                    kind: kind.to_string(),
                    line: index + 1,
                    text: String::new(),
                });
            }
            (Some(kind), Some(block)) => {
                panic!(
                    "line {}: `{kind}` in the block of line {}",
                    index + 1,
                    block.line
                )
            }
            (None, Some(block)) => {
                block.text.push_str(line);
                block.text.push('\n');
            }
            (None, None) => {}
        }
    }
    assert!(open.is_none(), "the last block does not end");
    blocks
}

fn assert_true(name: &str, document: &str) {
    let blocks = blocks(document);
    let mut runs = 0;
    for (index, block) in blocks.iter().enumerate() {
        let Block { kind, line, text } = block;
        match kind.as_str() {
            "vuzol" => {
                runs += 1;
                let result = Runtime::new().eval(text);
                result.unwrap_or_else(|error| panic!("{name}:{line}: {error}"));
            }
            "vuzol,no_run" => {
                let result = Runtime::new().check(text);
                result.unwrap_or_else(|error| panic!("{name}:{line}: {error}"));
            }
            "vuzol,refused" => {
                let Err(error @ JSError::Rejected(_)) = Runtime::new().eval(text) else {
                    panic!("{name}:{line}: the program is not refused");
                };
                let shown = blocks.get(index + 1).filter(|next| next.kind == "text");
                let shown = shown.unwrap_or_else(|| panic!("{name}:{line}: no `text` follows"));
                assert_eq!(
                    error.to_string().trim_end(),
                    shown.text.trim_end(),
                    "{name}:{line}"
                );
            }
            "vuzol,ignore" => {}
            other => assert!(!other.starts_with("vuzol"), "{name}:{line}: `{other}`"),
        }
    }
    assert!(runs > 0, "{name} has no program that runs");
}

#[test]
fn the_programs_in_the_language_reference_are_true() {
    let document = include_str!("../docs/language-reference.md");
    assert_true("language-reference.md", document);
}

#[test]
fn the_programs_in_the_readme_are_true() {
    assert_true("README.md", include_str!("../README.md"));
}
