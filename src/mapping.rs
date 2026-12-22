use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const SETTINGS_FILE: &str = "VolumeMIDIControl.settings.tsv";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cc,
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    kind: Kind,
    channel: u8,
    number: u8,
}

impl Binding {
    fn encode(self) -> String {
        let kind = if self.kind == Kind::Cc { "cc" } else { "note" };
        format!("{kind}:{}:{}", self.channel, self.number)
    }

    fn decode(value: &str) -> Option<Self> {
        let mut fields = value.split(':');
        let kind = match fields.next()? {
            "cc" => Kind::Cc,
            "note" => Kind::Note,
            _ => return None,
        };
        let channel = fields.next()?.parse().ok()?;
        let number = fields.next()?.parse().ok()?;
        (channel < 16 && number < 128 && fields.next().is_none()).then_some(Self {
            kind,
            channel,
            number,
        })
    }

    pub fn label(self) -> String {
        let kind = if self.kind == Kind::Cc { "CC" } else { "Note" };
        format!("Ch {} / {kind} {}", self.channel + 1, self.number)
    }
}

#[derive(Clone, Copy)]
pub struct Message {
    binding: Binding,
    value: u8,
}

impl Message {
    pub fn decode(packed: u32) -> Option<Self> {
        let status = packed as u8;
        let (kind, release) = match status & 0xf0 {
            0xb0 => (Kind::Cc, false),
            0x90 => (Kind::Note, false),
            0x80 => (Kind::Note, true),
            _ => return None,
        };
        let number = (packed >> 8) as u8;
        let value = (packed >> 16) as u8;
        (number < 128 && value < 128).then_some(Self {
            binding: Binding {
                kind,
                channel: status & 0xf,
                number,
            },
            value: if release { 0 } else { value },
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Volume,
    Button(ButtonAction),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonAction {
    Mute,
    PlayPause,
    Stop,
    NextTrack,
    PreviousTrack,
}

impl ButtonAction {
    pub const ALL: [Self; 5] = [
        Self::Mute,
        Self::PlayPause,
        Self::Stop,
        Self::NextTrack,
        Self::PreviousTrack,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mute => "Mute",
            Self::PlayPause => "Play/Pause",
            Self::Stop => "Stop",
            Self::NextTrack => "Next Track",
            Self::PreviousTrack => "Previous Track",
        }
    }
}

pub type ButtonStates = [bool; ButtonAction::ALL.len()];

#[derive(Debug, PartialEq)]
pub enum Action {
    Volume(f32),
    AdjustVolume(i16),
    Button(ButtonAction),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum VolumeMode {
    Absolute,
    #[default]
    TwosComplement,
    BinaryOffset,
    SignedBit,
    SignedBitReversed,
}

impl VolumeMode {
    pub const ENCODER_OPTIONS: [(Self, &'static str, &'static str); 4] = [
        (
            Self::TwosComplement,
            "Two’s complement (1 / 127)",
            "twos-complement",
        ),
        (
            Self::BinaryOffset,
            "Binary offset (65 / 63)",
            "binary-offset",
        ),
        (Self::SignedBit, "Signed bit (1 / 65)", "signed-bit"),
        (
            Self::SignedBitReversed,
            "Signed bit 2 (65 / 1)",
            "signed-bit-reversed",
        ),
    ];

    fn action(self, value: u8) -> Option<Action> {
        let value = i16::from(value);
        let steps = match self {
            Self::Absolute => return Some(Action::Volume(f32::from(value) / 127.0)),
            Self::TwosComplement if value >= 64 => value - 128,
            Self::TwosComplement => value,
            Self::BinaryOffset => value - 64,
            Self::SignedBit if value >= 64 => 64 - value,
            Self::SignedBit => value,
            Self::SignedBitReversed if value >= 64 => value - 64,
            Self::SignedBitReversed => -value,
        };
        (steps != 0).then_some(Action::AdjustVolume(steps))
    }

    fn decode(value: &str) -> Option<Self> {
        Self::ENCODER_OPTIONS
            .iter()
            .find(|(_, _, key)| *key == value)
            .map(|(mode, _, _)| *mode)
    }

    fn encode(self) -> &'static str {
        Self::ENCODER_OPTIONS
            .iter()
            .find(|(mode, _, _)| *mode == self)
            .unwrap()
            .2
    }
}

#[derive(Clone, Copy, Default)]
pub struct Bindings {
    pub volume: Option<Binding>,
    pub buttons: [Option<Binding>; ButtonAction::ALL.len()],
    pub volume_mode: VolumeMode,
}

impl Bindings {
    pub fn clear(&mut self, target: Target) {
        match target {
            Target::Volume => self.volume = None,
            Target::Button(button) => self.buttons[button as usize] = None,
        }
    }

    pub fn learn(&mut self, target: Target, input: Message) -> Result<bool, &'static str> {
        let binding = Some(input.binding);
        match target {
            Target::Volume if input.binding.kind == Kind::Cc => {
                if self.buttons.contains(&binding) {
                    return Err("That control is already assigned to a button action.");
                }
                self.volume = binding;
            }
            Target::Button(button) if input.value > 0 => {
                if self.volume == binding {
                    return Err("That control is already assigned to Master Volume.");
                }
                if self
                    .buttons
                    .iter()
                    .enumerate()
                    .any(|(index, assigned)| index != button as usize && *assigned == binding)
                {
                    return Err("That control is already assigned to another button action.");
                }
                self.buttons[button as usize] = binding;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn action(self, input: Message, held: &mut ButtonStates) -> Option<Action> {
        if self.volume == Some(input.binding) {
            return self.volume_mode.action(input.value);
        }
        let index = self
            .buttons
            .iter()
            .position(|binding| *binding == Some(input.binding))?;
        let pressed = input.value > 0;
        let was_held = std::mem::replace(&mut held[index], pressed);
        (pressed && !was_held).then_some(Action::Button(ButtonAction::ALL[index]))
    }
}

use crate::osd_font::OsdFont;

#[derive(Default)]
pub struct Config {
    pub selected: String,
    pub mappings: BTreeMap<String, Bindings>,
    pub osd_font: Option<OsdFont>,
    pub target_mpc_hc: bool,
}

impl Config {
    fn path() -> io::Result<PathBuf> {
        Ok(std::env::current_exe()?.with_file_name(SETTINGS_FILE))
    }

    pub fn load() -> io::Result<Self> {
        let legacy = std::env::var_os("LOCALAPPDATA").map(|base| {
            PathBuf::from(base)
                .join("VolumeMIDIControl")
                .join("settings.tsv")
        });
        Self::load_from(&Self::path()?, legacy.as_deref())
    }

    fn load_from(path: &Path, legacy: Option<&Path>) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(data) => return Ok(Self::decode(&data)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let Some(legacy) = legacy else {
            return Ok(Self::default());
        };
        match fs::read_to_string(legacy) {
            Ok(data) => {
                let config = Self::decode(&data);
                config.save_to(path)?;
                Ok(config)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn decode(data: &str) -> Self {
        let mut config = Self::default();
        for line in data.lines() {
            let fields: Vec<_> = line.split('\t').collect();
            match fields.as_slice() {
                ["device", id] => config.selected = (*id).into(),
                ["media-target", "mpc-hc"] => config.target_mpc_hc = true,
                ["osd-font", face, size, weight, italic, charset] => {
                    config.osd_font = OsdFont::decode(face, size, weight, italic, charset);
                }
                ["map", id, volume, mute, rest @ ..] => {
                    let volume = Binding::decode(volume).filter(|binding| binding.kind == Kind::Cc);
                    let mute = Binding::decode(mute).filter(|binding| Some(*binding) != volume);
                    let volume_mode = rest
                        .first()
                        .and_then(|mode| VolumeMode::decode(mode))
                        .unwrap_or(VolumeMode::Absolute);
                    let mut buttons = [None; ButtonAction::ALL.len()];
                    buttons[0] = mute;
                    for (index, field) in (1..buttons.len()).zip(rest.iter().skip(1)) {
                        buttons[index] = Binding::decode(field).filter(|binding| {
                            Some(*binding) != volume && !buttons[..index].contains(&Some(*binding))
                        });
                    }
                    config.mappings.insert(
                        (*id).into(),
                        Bindings {
                            volume,
                            buttons,
                            volume_mode,
                        },
                    );
                }
                _ => {}
            }
        }
        config
    }

    fn encode(&self) -> String {
        let mut data = format!("device\t{}\n", self.selected);
        if self.target_mpc_hc {
            data.push_str("media-target\tmpc-hc\n");
        }
        if let Some(font) = &self.osd_font {
            font.write_settings(&mut data);
        }
        let encode = |binding: Option<Binding>| binding.map(Binding::encode).unwrap_or_default();
        for (id, bindings) in &self.mappings {
            data.push_str(&format!(
                "map\t{id}\t{}\t{}",
                encode(bindings.volume),
                encode(bindings.buttons[0])
            ));
            let media = &bindings.buttons[1..];
            let has_media = media.iter().any(Option::is_some);
            if bindings.volume_mode != VolumeMode::Absolute || has_media {
                data.push('\t');
                if bindings.volume_mode != VolumeMode::Absolute {
                    data.push_str(bindings.volume_mode.encode());
                }
            }
            if has_media {
                for &binding in media {
                    data.push('\t');
                    data.push_str(&encode(binding));
                }
            }
            data.push('\n');
        }
        data
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::path()?)
    }

    fn save_to(&self, path: &Path) -> io::Result<()> {
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temporary, self.encode())?;
        if let Err(error) = fs::rename(&temporary, path) {
            let _ = fs::remove_file(temporary);
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(status: u8, number: u8, value: u8) -> Message {
        Message::decode(u32::from_le_bytes([status, number, value, 0])).unwrap()
    }

    #[test]
    fn volume_uses_full_range_and_matches_channel() {
        let mut bindings = Bindings {
            volume_mode: VolumeMode::Absolute,
            ..Bindings::default()
        };
        bindings.learn(Target::Volume, input(0xb2, 7, 64)).unwrap();
        let mut held = ButtonStates::default();
        assert_eq!(
            bindings.action(input(0xb2, 7, 0), &mut held),
            Some(Action::Volume(0.0))
        );
        assert_eq!(
            bindings.action(input(0xb2, 7, 127), &mut held),
            Some(Action::Volume(1.0))
        );
        assert_eq!(bindings.action(input(0xb3, 7, 127), &mut held), None);
        assert!(
            bindings
                .learn(Target::Button(ButtonAction::Mute), input(0xb2, 7, 127))
                .is_err()
        );
    }

    #[test]
    fn encoder_modes_decode_direction_speed_and_neutral() {
        for (mode, clockwise, counterclockwise, neutral, accelerated) in [
            (VolumeMode::TwosComplement, 1, 127, 0, 4),
            (VolumeMode::BinaryOffset, 65, 63, 64, 68),
            (VolumeMode::SignedBit, 1, 65, 64, 4),
            (VolumeMode::SignedBitReversed, 65, 1, 64, 68),
        ] {
            let mut bindings = Bindings {
                volume_mode: mode,
                ..Bindings::default()
            };
            bindings
                .learn(Target::Volume, input(0xb2, 7, clockwise))
                .unwrap();
            let mut held = ButtonStates::default();
            assert_eq!(
                bindings.action(input(0xb2, 7, clockwise), &mut held),
                Some(Action::AdjustVolume(1))
            );
            assert_eq!(
                bindings.action(input(0xb2, 7, counterclockwise), &mut held),
                Some(Action::AdjustVolume(-1))
            );
            assert_eq!(bindings.action(input(0xb2, 7, neutral), &mut held), None);
            assert_eq!(
                bindings.action(input(0xb2, 7, accelerated), &mut held),
                Some(Action::AdjustVolume(4))
            );
        }
    }

    #[test]
    fn old_mappings_keep_absolute_mode_and_relative_modes_round_trip() {
        let old = Config::decode("map\tcontroller\tcc:2:7\t\n");
        assert!(old.mappings["controller"].volume_mode == VolumeMode::Absolute);
        for (_, _, key) in VolumeMode::ENCODER_OPTIONS {
            let text = format!("device\tcontroller\nmap\tcontroller\tcc:2:7\t\t{key}\n");
            assert_eq!(Config::decode(&text).encode(), text);
        }
    }

    #[test]
    fn media_bindings_round_trip_and_track_each_press_independently() {
        let mut config = Config::decode("device\tcontroller\nmap\tcontroller\tcc:2:7\tnote:0:40\n");
        assert!(!config.target_mpc_hc);
        config.target_mpc_hc = true;
        let bindings = config.mappings.get_mut("controller").unwrap();
        for (index, button) in ButtonAction::ALL.into_iter().enumerate().skip(1) {
            bindings
                .learn(Target::Button(button), input(0xb0, 40 + index as u8, 127))
                .unwrap();
        }
        assert!(
            bindings
                .learn(Target::Button(ButtonAction::Stop), input(0xb0, 41, 127))
                .is_err()
        );

        let saved = config.encode();
        let config = Config::decode(&saved);
        assert!(config.target_mpc_hc);
        assert_eq!(config.encode(), saved);
        let mut bindings = config.mappings["controller"];
        assert!(bindings.volume_mode == VolumeMode::Absolute);
        assert!(bindings.buttons[0].is_some());

        let mut held = ButtonStates::default();
        for (index, button) in ButtonAction::ALL.into_iter().enumerate().skip(1) {
            let number = 40 + index as u8;
            assert_eq!(
                bindings.action(input(0xb0, number, 127), &mut held),
                Some(Action::Button(button))
            );
        }
        assert_eq!(bindings.action(input(0xb0, 41, 127), &mut held), None);
        assert_eq!(bindings.action(input(0xb0, 41, 0), &mut held), None);
        assert_eq!(
            bindings.action(input(0xb0, 41, 127), &mut held),
            Some(Action::Button(ButtonAction::PlayPause))
        );
        bindings.clear(Target::Button(ButtonAction::Stop));
        assert_eq!(bindings.action(input(0xb0, 42, 127), &mut held), None);
    }

    #[test]
    fn mute_toggles_once_per_note_or_cc_press() {
        for (press, release) in [(0x90, 0x80), (0x90, 0x90), (0xb0, 0xb0)] {
            let mut bindings = Bindings::default();
            bindings
                .learn(Target::Button(ButtonAction::Mute), input(press, 40, 127))
                .unwrap();
            let mut held = ButtonStates::default();
            assert_eq!(
                bindings.action(input(press, 40, 127), &mut held),
                Some(Action::Button(ButtonAction::Mute))
            );
            assert_eq!(bindings.action(input(press, 40, 127), &mut held), None);
            assert_eq!(bindings.action(input(release, 40, 0), &mut held), None);
            assert_eq!(
                bindings.action(input(press, 40, 127), &mut held),
                Some(Action::Button(ButtonAction::Mute))
            );
        }
    }

    #[test]
    fn config_round_trips_mappings_and_empty_slots() {
        let text =
            "device\tdevice-1\nmap\tdevice-1\tcc:2:7\tnote:0:40\nmap\tdevice-2\t\tcc:15:127\n";
        assert_eq!(Config::decode(text).encode(), text);
        assert!(Binding::decode("cc:16:7").is_none());
        assert!(Binding::decode("note:0:128").is_none());
    }

    #[test]
    fn osd_font_round_trips_in_portable_settings() {
        let text = "device\tcontroller\nosd-font\tSegoe UI\t165\t700\t1\t1\n";
        assert_eq!(Config::decode(text).encode(), text);
        assert!(
            Config::decode("osd-font\tSegoe UI\t0\t400\t0\t1\n")
                .osd_font
                .is_none()
        );
    }

    #[test]
    fn legacy_settings_migrate_and_portable_settings_take_precedence() -> io::Result<()> {
        let directory = std::env::temp_dir().join(format!(
            "VolumeMIDIControl-portable-test-{}",
            std::process::id()
        ));
        fs::create_dir(&directory)?;
        let result = (|| {
            let legacy = directory.join("legacy.tsv");
            let portable = directory.join(SETTINGS_FILE);
            let migrated = "device\tcontroller\nmap\tcontroller\tcc:2:7\tnote:0:40\n";
            let empty = Config::load_from(&portable, Some(&legacy))?;
            assert!(empty.selected.is_empty());
            assert!(!portable.exists());

            fs::write(&legacy, migrated)?;
            let mut config = Config::load_from(&portable, Some(&legacy))?;
            assert_eq!(fs::read_to_string(&portable)?, migrated);
            config.selected.clear();
            config.save_to(&portable)?;

            let relocated = directory.join("relocated.tsv");
            fs::copy(portable, &relocated)?;
            let config = Config::load_from(&relocated, Some(&legacy))?;
            assert!(config.selected.is_empty());
            assert!(config.mappings["controller"].volume.is_some());
            assert!(config.mappings["controller"].buttons[0].is_some());
            assert_eq!(fs::read_to_string(legacy)?, migrated);
            Ok(())
        })();
        let cleanup = fs::remove_dir_all(directory);
        result.and(cleanup)
    }
}
