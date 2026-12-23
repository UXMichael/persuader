---
description: Write the changelog since the last tag
argument-hint: "[from..to]"
---
Write a changelog for users of this project. Range of commits: $ARGUMENTS

If no range is named above, take the commits since the last tag (`git describe --tags --abbrev=0`).

Read the commits with `git log` and look at the diff where a message is not clear. Group the entries under Added, Changed, Fixed and Removed, and leave out empty groups. Each entry says in one line what changes for a user. Leave out refactorings, tests and formatting. Name breaking changes first, with what to do about them.

If the project has a changelog, follow its format and add the entries there. Otherwise only answer with the text.
