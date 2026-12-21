# Changelog

All notable changes to this crate are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate
follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `convert` and `convert_parameterized`: CEL to SQL `WHERE` conditions, with
  `Options` (dialect, schemas, JSON variables, column aliases, depth and
  output limits, the first placeholder number, schema validation).
- The PostgreSQL dialect.
- `Schema` and `FieldSchema`, which stand in for a type checker.
- `Error`, whose `kind()` names the conformance suite's error kinds.
- The conformance suite v0.16.0, pinned under `conformance/`, with a text
  runner (`cargo test --test conformance`) that applies `gaps.yaml` and
  checks each claimed capability with a probe. PostgreSQL passes every case.
