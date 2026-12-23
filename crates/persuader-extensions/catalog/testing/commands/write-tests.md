---
description: Write tests for a file, a function or the last changes
argument-hint: "[what to test]"
---
Write tests for: $ARGUMENTS

If nothing is named above, write tests for the uncommitted changes.

1. Find out how this project tests: framework, folder, names, helpers. Follow that and add no new dependency.
2. Read the code under test and list the cases that matter, including errors and limits.
3. Write the tests, then run them. If one fails because the code is wrong, keep the test and tell me about the bug instead of adapting the test.
