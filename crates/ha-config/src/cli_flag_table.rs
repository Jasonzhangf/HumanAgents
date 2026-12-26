//! Single authoritative CLI flag data table shared by server config override parsing and
//! client positional-argument scanning.

use crate::ConfigOverrides;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliConfigField {
    None,
    DataRoot,
    RccUrl,
    Model,
    Provider,
    Port,
    Host,
    Headless,
    LowPower,
    UltraLowPower,
    LowPowerOff,
    LowPowerMaxConcurrency,
    LowPowerMemoryMb,
    ConfigPath,
    CeoUrl,
    AdvertiseUrl,
    MaxSessionsMb,
    AutoArchiveDays,
    SessionsBackupDir,
    PlaygroundDir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliFlagSpec {
    pub wire: &'static str,
    pub takes_value: bool,
    pub config_field: CliConfigField,
}

// @table:protocols object=CliFlag module=cli_flag_table protocol=cli_flag dir=cli
pub const CLI_FLAG_TABLE: &[CliFlagSpec] = &[
    CliFlagSpec { wire: "--url", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "--port", takes_value: true, config_field: CliConfigField::Port },
    CliFlagSpec { wire: "--project", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "-p", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "--message", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "-m", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "--file", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "-f", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "--timeout", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "--provider", takes_value: true, config_field: CliConfigField::Provider },
    CliFlagSpec { wire: "--limit", takes_value: true, config_field: CliConfigField::None },
    CliFlagSpec { wire: "--data-root", takes_value: true, config_field: CliConfigField::DataRoot },
    CliFlagSpec { wire: "--rcc-url", takes_value: true, config_field: CliConfigField::RccUrl },
    CliFlagSpec { wire: "--model", takes_value: true, config_field: CliConfigField::Model },
    CliFlagSpec { wire: "--host", takes_value: true, config_field: CliConfigField::Host },
    CliFlagSpec { wire: "--headless", takes_value: false, config_field: CliConfigField::Headless },
    CliFlagSpec { wire: "--low-power", takes_value: false, config_field: CliConfigField::LowPower },
    CliFlagSpec { wire: "--ultra-low-power", takes_value: false, config_field: CliConfigField::UltraLowPower },
    CliFlagSpec { wire: "--no-low-power", takes_value: false, config_field: CliConfigField::LowPowerOff },
    CliFlagSpec { wire: "--low-power-max-concurrency", takes_value: true, config_field: CliConfigField::LowPowerMaxConcurrency },
    CliFlagSpec { wire: "--low-power-memory-mb", takes_value: true, config_field: CliConfigField::LowPowerMemoryMb },
    CliFlagSpec { wire: "--config", takes_value: true, config_field: CliConfigField::ConfigPath },
    CliFlagSpec { wire: "--ceo-url", takes_value: true, config_field: CliConfigField::CeoUrl },
    CliFlagSpec { wire: "--advertise-url", takes_value: true, config_field: CliConfigField::AdvertiseUrl },
    CliFlagSpec { wire: "--max-sessions-mb", takes_value: true, config_field: CliConfigField::MaxSessionsMb },
    CliFlagSpec { wire: "--auto-archive-days", takes_value: true, config_field: CliConfigField::AutoArchiveDays },
    CliFlagSpec { wire: "--sessions-backup-dir", takes_value: true, config_field: CliConfigField::SessionsBackupDir },
    CliFlagSpec { wire: "--playground-dir", takes_value: true, config_field: CliConfigField::PlaygroundDir },
];

pub fn cli_flag_spec(flag: &str) -> Option<&'static CliFlagSpec> {
    appsdk_table_engine::find_rule(CLI_FLAG_TABLE, |spec| spec.wire == flag)
        .expect("CLI_FLAG_TABLE must be conflict free")
}

pub fn read_flag(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

pub fn read_multi_flag(args: &[String], flag: &str) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].clone()).collect()
}

pub fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

pub fn read_project_flag(args: &[String]) -> Option<String> {
    read_flag(args, "--project").or_else(|| read_flag(args, "-p"))
}

fn apply_cli_config_field(ov: &mut ConfigOverrides, field: CliConfigField, value: Option<&str>) {
    match field {
        CliConfigField::None => {}
        CliConfigField::DataRoot => ov.data_root = value.map(PathBuf::from),
        CliConfigField::RccUrl => ov.rcc_base_url = value.map(ToString::to_string),
        CliConfigField::Model => ov.model = value.map(ToString::to_string),
        CliConfigField::Provider => ov.provider = value.map(ToString::to_string),
        CliConfigField::Port => ov.port = value.and_then(|s| s.parse::<u16>().ok()),
        CliConfigField::Host => ov.host = value.map(ToString::to_string),
        CliConfigField::Headless => ov.headless = Some(true),
        CliConfigField::LowPower => ov.low_power = Some(true),
        CliConfigField::UltraLowPower => {
            ov.ultra_low_power = Some(true);
            ov.low_power = Some(true);
        }
        CliConfigField::LowPowerOff => {
            ov.low_power = Some(false);
            ov.ultra_low_power = Some(false);
        }
        CliConfigField::LowPowerMaxConcurrency => {
            ov.low_power_max_concurrency = value.and_then(|s| s.parse::<usize>().ok())
        }
        CliConfigField::LowPowerMemoryMb => {
            ov.low_power_memory_soft_limit_mb = value.and_then(|s| s.parse::<u64>().ok())
        }
        CliConfigField::ConfigPath => ov.config_path = value.map(PathBuf::from),
        CliConfigField::CeoUrl => ov.ceo_url = value.map(ToString::to_string),
        CliConfigField::AdvertiseUrl => ov.advertise_url = value.map(ToString::to_string),
        CliConfigField::MaxSessionsMb => {
            ov.max_sessions_mb = value.and_then(|s| s.parse::<u64>().ok())
        }
        CliConfigField::AutoArchiveDays => {
            ov.auto_archive_after_days = value.and_then(|s| s.parse::<u64>().ok())
        }
        CliConfigField::SessionsBackupDir => {
            ov.sessions_backup_dir = value.map(PathBuf::from)
        }
        CliConfigField::PlaygroundDir => ov.playground_dir = value.map(PathBuf::from),
    }
}

/// Parses every config override flag from the single authoritative CLI flag table.
pub fn parse_cli_config_overrides(args: &[String]) -> ConfigOverrides {
    let mut ov = ConfigOverrides::default();
    for spec in CLI_FLAG_TABLE {
        if spec.config_field == CliConfigField::None {
            continue;
        }
        if spec.takes_value {
            if let Some(val) = read_flag(args, spec.wire) {
                apply_cli_config_field(&mut ov, spec.config_field, Some(val.as_str()));
            }
        } else if has_flag(args, spec.wire) {
            apply_cli_config_field(&mut ov, spec.config_field, None);
        }
    }
    ov
}
