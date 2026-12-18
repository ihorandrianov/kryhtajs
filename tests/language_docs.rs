//! Keeps runnable examples in the language reference synchronized with the
//! parser and evaluator. Blocks marked `vuzol,no_run` are illustrative and
//! may require host capabilities or durable storage.

use vuzol::Runtime;

#[test]
fn runnable_language_reference_blocks_execute() {
    let reference = include_str!("../docs/language-reference.md");
    let mut block = None::<String>;
    let mut block_number = 0;

    for line in reference.lines() {
        if line == "```vuzol" {
            assert!(block.is_none(), "nested runnable code block");
            block_number += 1;
            block = Some(String::new());
        } else if line == "```" {
            if let Some(source) = block.take() {
                Runtime::new().eval(&source).unwrap_or_else(|error| {
                    panic!("language reference block {block_number} failed: {error}\n{source}")
                });
            }
        } else if let Some(source) = &mut block {
            source.push_str(line);
            source.push('\n');
        }
    }

    assert!(block.is_none(), "unterminated runnable code block");
    assert!(
        block_number > 0,
        "language reference has no runnable examples"
    );
}
