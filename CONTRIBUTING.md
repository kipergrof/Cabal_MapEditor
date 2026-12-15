# Contributing

## Build

    cargo build --release --jobs 8

Windows x64 with the stable MSVC Rust toolchain is the supported target.

## Tests

    cargo test --release --jobs 8

This needs no game files: the core tests use synthetic fixtures generated in code (`cabal_map::testdata`, `cabal_ebm::testdata`). With your own client files, run the data-dependent tests too:

    scripts\test-with-data.ps1 -Data "D:\Games\Cabal\Data" [-Samples <folder with original .map files>] [-Textures <texture library>]
    scripts/test-with-data.sh  <Data> [samples] [textures]

These set `CABAL_DATA`, `CABAL_MAP_SAMPLES` and `CABAL_MAP_TEXTURES`. Data-dependent tests print `skipped: set CABAL_DATA` and pass when the variables are unset. The all-maps sweeps run in parallel (up to 8 threads) and report every failing map.

## Pull requests

- **No game assets**: no `.mcl`, `.map`, `.ebm`, `.ebs`, textures, screenshots or renders of game content, and no text copied from the game's or the original editor's source code. Describe formats in your own words.
- Tests write only to temp folders. Keep code and comments concise and in English.
- Run `cargo fmt`-style consistent formatting with the surrounding code and make sure `cargo test` passes.
