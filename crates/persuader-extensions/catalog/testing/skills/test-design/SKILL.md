---
name: test-design
description: How to choose and write test cases that find bugs. Use it when you write or review tests.
---
# Choosing test cases

- Test behavior that callers rely on, not how the code is built inside. A refactoring should not break a test.
- For each input think of: empty, one, many, the largest allowed, just beyond it, wrong type or encoding, duplicates.
- For each effect think of: it fails halfway, it runs twice, two run at the same time.
- A bug that was fixed gets a test that fails without the fix.

# Writing them

- One reason to fail per test. The name says what is expected, for example `an_empty_file_has_no_lines`.
- Build only the data the case needs, and show it in the test.
- Do not use the network, the clock or random values. Pass them in.
- Prefer the real thing to a mock. Mock only what is slow, external or not deterministic.
- Make sure that a new test can fail: break the code once and look.
