//! Driver variants.
//!
//! The ARM7 sound driver changed across NitroSDK and TwlSDK releases. Each [`Variant`] switches
//! one behaviour that differs between retail driver builds; [`Variant::for_driver`] maps the
//! driver generations found in the corpus to their switches. Every switch was read from our
//! decompiles of the retail drivers and is checked by the byte-exact gate.

/// Behaviour switches of one driver build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Variant {
    /// Start = prepare + start-prepared (player flags `active | started`); the tempo counter
    /// starts at 240, so the first periodic tick already steps the sequence; the shared tick
    /// counter adds the steps executed. Older drivers start the player at once with the
    /// counter at 0 and add the steps due.
    pub prepared_start: bool,
    /// Tracks and channels carry a pan range (track `+0x01`, channel `+0x04`; 127 = full).
    pub pan_range: bool,
    /// The track volume sum and the extra volume clamp at -0x8000, and the volume LFO is only
    /// applied above -0x8000.
    pub volume_clamp: bool,
    /// `0xC8` (tie) releases the track's channels and detaches them; older drivers only
    /// release. Older drivers also release on `0xC9` (portamento key) and `0xCE` (portamento
    /// switch).
    pub tie_detaches: bool,
    /// `0xD6` (print variable, no effect) and `0xD7` (mute) exist.
    pub mute_command: bool,
    /// An instrument release of 255 means "no release": the note length becomes -1 (play to
    /// the end of the wave) and the release rate is that of value 0.
    pub release_disable: bool,
    /// Wave-archive offsets at or above `0x0200_0000` are absolute addresses.
    pub absolute_wave_offsets: bool,
    /// The bank lookup accepts instrument type 5 (copied, then not played).
    pub inst_kind5: bool,
}

impl Variant {
    /// NitroSDK 2.x (2004-2005) driver: immediate start, no pan range, no clamps.
    pub const NITRO_2: Variant = Variant {
        prepared_start: false,
        pan_range: false,
        volume_clamp: false,
        tie_detaches: false,
        mute_command: false,
        release_disable: false,
        absolute_wave_offsets: false,
        inst_kind5: false,
    };

    /// NitroSDK 3.x and later, and TwlSDK: every switch on.
    pub const NITRO_4: Variant = Variant {
        prepared_start: true,
        pan_range: true,
        volume_clamp: true,
        tie_detaches: true,
        mute_command: true,
        release_disable: true,
        absolute_wave_offsets: true,
        inst_kind5: true,
    };
}

impl Default for Variant {
    fn default() -> Self {
        Variant::NITRO_4
    }
}
