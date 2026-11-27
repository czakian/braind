# is_email

`is_email(s)` returns True only when **all** hold:
- exactly one `@`
- local part (before `@`) is non-empty, does not start or end with `.`, and has no consecutive dots; allowed characters are letters, digits, and `. _ % + -`
- domain is two or more labels joined by `.`; each label is non-empty, uses only letters, digits and `-`, and does not start or end with `-`
- the final label (TLD) is at least 2 characters, letters only
