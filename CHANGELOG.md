# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `Patcher`, which rebuilds a new firmware image from the old image and a
  `sequential` `detools` patch.
- `AsyncPatcher` (feature `async`).
- `finish_with` and the `Sha256Hasher` trait, for a SHA-256 computation of the
  caller.
- `heatshrink` compression (feature `heatshrink`, on by default).
