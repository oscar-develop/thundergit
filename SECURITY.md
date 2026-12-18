# Security policy

## Supported versions

Only the latest release gets security fixes. ThunderGit tells you when a new one is out.

## Reporting a vulnerability

Please **don't open a public issue**. Report it privately through GitHub:
[Security › Report a vulnerability](https://github.com/oscar-develop/thundergit/security/advisories/new).

Say what is affected, how to reproduce it and what an attacker could do. You will get an answer within a week. Once a fix
is released, the advisory is published with credit to you, unless you prefer otherwise.

Things that are in scope, for example: a way to read the credentials ThunderGit saved in the system keyring, another
local program answering git's credential questions in its place, a repository (its config, hooks aside, its file names
or its contents) that makes ThunderGit run code you didn't ask for, or a destructive operation that runs without the
confirmation it should have.

Hooks are not in scope: git runs a repository's hooks by design, in ThunderGit as in a terminal. Only open
repositories you trust.

## How credentials are handled

ThunderGit stores no passwords of its own. git's credential helper is used as you configured it. When git or ssh need to
ask for a user name, token or passphrase, the question goes to a ThunderGit dialog through a local connection that only
accepts ThunderGit's own helper process (127.0.0.1, random port, one-time token). An answer is kept only if you tick
"remember", and then only in the Windows Credential Manager.

The personal access token of a GitHub or GitLab account you add in Settings › Accounts is checked against that
service, then kept only in the Windows Credential Manager; removing the account deletes it. It is sent only to that
service's API over HTTPS and, when git asks for that server's password, to git. New SSH keys are created in your
`.ssh` folder by Git for Windows' `ssh-keygen`; ThunderGit never reads or sends a private key.

## Fake downloads

ThunderGit is only distributed from this repository's [Releases](https://github.com/oscar-develop/thundergit/releases) and
[thundercode.es/thundergit](https://thundercode.es/thundergit). If you find it offered anywhere else, or someone asks you
to run a command to install or fix it, please report it the same way.
