//! Rules evaluated on a `tree-sitter-bash` word-only parse tree.
//!
//! Only rules proven equal-or-stricter than their text twin are ported here.
//! The text checker stays as a second pass for the whole migration, so a
//! `None` from the parse layer (syntax error, unsupported node, dynamic word)
//! always falls back to the existing verdict instead of granting approval.

use super::{parse, pipe_argv, SecurityError};

/// Run the AST rules that are currently ported. Returns `Ok(())` when the
/// command has no word-only parse or passes every ported rule.
pub(super) fn check(command: &str) -> Result<(), SecurityError> {
    let Some(pipelines) = parse::word_only_pipelines(command) else {
        return Ok(());
    };
    check_piped_into_interpreter(&pipelines)
}

/// AST twin of the text checker's `PipedIntoInterpreter` rule: in a pipeline,
/// every downstream command that is an interpreter reading its program from
/// stdin is refused.
pub(super) fn check_piped_into_interpreter(
    pipelines: &[Vec<Vec<String>>],
) -> Result<(), SecurityError> {
    for group in pipelines {
        for argv in group.iter().skip(1) {
            let Some(command) = argv.first() else {
                continue;
            };
            let name = command.to_lowercase();
            if pipe_argv::reads_program_from_stdin(&name, &argv[1..]) {
                return Err(SecurityError::PipedIntoInterpreter(name));
            }
        }
    }
    Ok(())
}
