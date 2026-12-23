---
description: Review the uncommitted changes, or what you name
argument-hint: "[files, commit or question]"
---
Review this code: $ARGUMENTS

If nothing is named above, review the uncommitted changes (`git diff HEAD`). If there are none, review the last commit.

Do not change any files. Read the code around each change before you judge it. Report bugs, missing error handling, security problems and broken behavior:

- the most serious finding first, each with file and line,
- for each finding a concrete case in which the code goes wrong and a short proposal,
- no remarks about formatting or taste.

If you find nothing, say so in one sentence.
