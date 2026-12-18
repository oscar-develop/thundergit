<!--
  Template for each release's notes. The workflow replaces {{VERSION}} and appends
  the SHA-256 table with the VirusTotal links. Fill in "What's new" in the draft
  before publishing it.
-->
## What's new

- …

## Download

| Windows | x64 (most PCs) | ARM64 (Snapdragon, Surface Pro X…) |
|---|---|---|
| **Installer** (recommended, no admin rights) | [ThunderGit-Setup-x64.exe](https://github.com/oscar-develop/thundergit/releases/download/v{{VERSION}}/ThunderGit-Setup-x64.exe) | [ThunderGit-Setup-arm64.exe](https://github.com/oscar-develop/thundergit/releases/download/v{{VERSION}}/ThunderGit-Setup-arm64.exe) |
| **MSI** (all users, GPO / Intune) | [ThunderGit-x64.msi](https://github.com/oscar-develop/thundergit/releases/download/v{{VERSION}}/ThunderGit-x64.msi) | [ThunderGit-arm64.msi](https://github.com/oscar-develop/thundergit/releases/download/v{{VERSION}}/ThunderGit-arm64.msi) |
| **Portable ZIP** | [ThunderGit-portable-x64.zip](https://github.com/oscar-develop/thundergit/releases/download/v{{VERSION}}/ThunderGit-portable-x64.zip) | [ThunderGit-portable-arm64.zip](https://github.com/oscar-develop/thundergit/releases/download/v{{VERSION}}/ThunderGit-portable-arm64.zip) |

> [!NOTE]
> ThunderGit is not code-signed yet, so SmartScreen may warn on the first run: choose **More info → Run anyway**.
> Some antivirus engines may flag new unsigned builds; it is a false positive. Compare the SHA-256 below with your download and check the VirusTotal scan.
> Only download ThunderGit from this repository's Releases or from [thundercode.es/thundergit](https://thundercode.es/thundergit).
