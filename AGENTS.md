# Repository guidance

## Project

VISOR is a Windows-only Rust 2024 desktop application. It uses webcam presence detection to dim, sleep, and wake displays, with a native tray menu and tuning window. Read README.md for current behavior, configuration, requirements, and packaging. This is a fork; preserve upstream attribution and bundled component licences.

## Code map

- `src/main.rs` and `src/app/`: process startup and application orchestration.
- `src/core/`: state machine, engine, timing, and decision logic.
- `src/sense/`: camera, face/person detection, motion, idle, and other input signals.
- `src/actions/`: display control, restoration, overlays, chime, and speaker standby.
- `src/ui/`: native Windows tray and tuning window.
- `src/config.rs`: configuration parsing, defaults, and validation.
- `tests/`: integration tests, including explicitly ignored hardware tests.
- `docs/`: design notes; read the relevant note when changing its feature.
- `scripts/package.ps1`: release packaging. `build.rs` builds native resources and bundled JPEG XL support.
- `assets/` and `models/`: bundled application assets and detection models.

## Build and validation

Use Windows and stable Rust with edition 2024 support. Native builds also require the WinLibs C/C++ tools, CMake, and Ninja on PATH, as described in README.md. In PowerShell, set `$env:CMAKE_GENERATOR = "Ninja"` before building.

- `cargo build`: development build.
- `cargo build --release`: release build.
- `cargo test --lib`: hardware-free library tests; use this as the baseline for logic changes.
- `cargo test --test speaker_standby`: configuration integration tests for speaker standby.
- `cargo fmt -- --check`: check Rust formatting.

Run tests relevant to the change and report what ran and any blockers. Documentation-only changes do not require a native build. Inspect tests before running integration suites: ignored tests can open the camera or change physical display state. Do not enable `VISOR_POWER_TESTS` or run tests that power off monitors without explicit authorization. Photo-based person detection tests require an input image; see `tests/person_image.rs`.

## Implementation conventions

Follow the surrounding Rust style and module boundaries. Keep decision logic testable separately from Windows adapters. Add regression coverage for meaningful state, timing, configuration, and recovery changes using existing test patterns.

Display restoration is a critical invariant. Preserve recovery on errors, thread failures, panic unwinding, and shutdown. Do not change the release profile to `panic = "abort"`; Cargo.toml explains why unwinding is required to restore displays.

Keep configuration defaults, validation, saved settings, UI controls, and README documentation consistent when adding or changing settings. Preserve compatibility with existing configuration where practical. Keep hardware-dependent behavior behind the existing abstractions and opt-in test gates.

Inspect the working tree before editing and preserve unrelated changes. Avoid editing generated build output in `target/` or release artifacts in `dist/` as source changes. Update licences and packaging when changing bundled dependencies or assets. The original design spec referenced by code comments is in the upstream repository and is not included here; do not invent its contents.
