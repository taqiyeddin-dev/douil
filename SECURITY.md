# Security

douil evaluates untrusted rule ASTs against candidate data. The
rule language is bounded by design: no loops, no I/O, no user
functions, explicit size limits, and compile-time validation.
Malformed schemas, rules, JSON, chunks, or parameters must produce
errors, never panics or unbounded work. A case that violates that
is a security bug.

Please report vulnerabilities privately through GitHub's private
vulnerability reporting on this repository rather than a public
issue. Include the schema, rule set, and input that reproduces it.
