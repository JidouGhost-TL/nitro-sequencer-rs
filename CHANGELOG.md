# Changelog

All notable changes to this crate. Versions follow [Semantic Versioning](https://semver.org/);
before 1.0, a minor version (0.x) may break the API and a patch version does not.

## 0.1.0

First public release.

- `Driver`: the NitroSDK ARM7 SND driver (players, the track pool, the command set, channel
  allocation, envelope / sweep / LFO / volume / pitch / pan per tick, register writes), ported
  from the retail drivers.
- `Variant`: the behaviour switches of the driver builds from NitroSDK 2.0 to TwlSDK 5.5, and
  `Variant::detect`, which reads them from a game's ARM7 module (ARM and Thumb builds).
- `Renderer`: one sequence with the canonical drive of the golden harness; per-tick sound
  registers (`registers`) and audio through `nds-spu` (`render_interval`).
- Golden tests: the external corpus key `snd-synth-render` (retail sequences against each
  title's own driver) and an in-repository synthetic sequence checked against 37 retail driver
  builds.
- Corrupt files and layouts do not panic: addresses read from the files wrap in the 32-bit
  address space.
