//! What git gets when it runs ThunderGit itself, with the real executable.

use std::process::Command;

/// Git runs the editor with the same environment as everything else, where there is what is
/// needed to ask for a password: it must not be taken for a question.
#[test]
fn the_editor_of_a_rebase_is_not_a_password_question() {
    let dir = tempfile::tempdir().unwrap();
    let (prepared, todo) = (
        dir.path().join("prepared"),
        dir.path().join("git-rebase-todo"),
    );
    std::fs::write(&prepared, "pick 2\npick 1\n").unwrap();
    std::fs::write(&todo, "pick 1\npick 2\n").unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_thundergit"))
        .arg("--sequence-editor")
        .args([&prepared, &todo])
        // Nobody listens there.
        .env("THUNDERGIT_ASKPASS_PORT", "1")
        .env("THUNDERGIT_ASKPASS_TOKEN", "x")
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
    assert_eq!(std::fs::read_to_string(&todo).unwrap(), "pick 2\npick 1\n");
}
