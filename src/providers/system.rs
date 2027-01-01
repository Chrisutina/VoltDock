//! Windows system ACPI battery provider (`GetSystemPowerStatus`, v2).
//! - Cleanly distinguishes `ExternalPower` (AC plugged, battery conservation / not actively charging)
//!   from `Charging` (charging flag bit 8 set) and `Full` (>= 100% on AC).

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, TransportKind,
};
use crate::providers::win_ffi::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub fn probe() -> Option<RawBatteryReading> {
    #[cfg(windows)]
    {
        let mut sps = SYSTEM_POWER_STATUS::default();
        if unsafe { GetSystemPowerStatus(&mut sps) } == 0 {
            return None;
        }
        parse_system_power(&sps)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn parse_system_power(sps: &SYSTEM_POWER_STATUS) -> Option<RawBatteryReading> {
    if sps.BatteryLifePercent > 100 {
        return None;
    }
    if sps.BatteryFlag != 255 && (sps.BatteryFlag & 128) != 0 {
        return None;
    }

    let flag_known = sps.BatteryFlag != 255;
    let charging = if flag_known && (sps.BatteryFlag & 8) != 0 {
        ChargingState::Charging
    } else if sps.ACLineStatus == 1 && sps.BatteryLifePercent >= 100 {
        ChargingState::Full
    } else if sps.ACLineStatus == 1 {
        ChargingState::ExternalPower
    } else if sps.ACLineStatus == 0 {
        ChargingState::Discharging
    } else {
        ChargingState::Unknown
    };

    let native_eta_minutes = if charging == ChargingState::Discharging
        && sps.BatteryLifeTime != u32::MAX
        && sps.BatteryLifeTime >= 60
    {
        Some(sps.BatteryLifeTime / 60)
    } else {
        None
    };

    let source_note = match charging {
        ChargingState::ExternalPower => Some("已接电源，未处于充电状态".into()),
        _ => None,
    };

    Some(RawBatteryReading {
        id: "acpi:system".into(),
        merge_key: None,
        container_id: None,
        name: "本机电池".into(),
        vendor: "ACPI".into(),
        kind: DeviceKind::Laptop,
        transport: TransportKind::Acpi,
        protocol_label: "ACPI".into(),
        source_priority: 80,
        percent: sps.BatteryLifePercent,
        precision: BatteryPrecision::Exact,
        charging,
        connection: ConnectionState::Online,
        voltage_mv: None,
        native_eta_minutes,
        sub_batteries: None,
        source_note,
        retain_on_sleep: false,
        telemetry_unavailable: false,
        preserved_observed_at_ms: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_ac_plugged_not_charging_to_external_power() {
        let sps = SYSTEM_POWER_STATUS {
            ACLineStatus: 1,
            BatteryFlag: 1,
            BatteryLifePercent: 81,
            BatteryLifeTime: u32::MAX,
            ..Default::default()
        };
        let r = parse_system_power(&sps).unwrap();
        assert_eq!(r.charging, ChargingState::ExternalPower);
        assert_eq!(r.percent, 81);
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn ac_seconds_never_mean_minutes_to_full() {
        let mut status = SYSTEM_POWER_STATUS {
            ACLineStatus: 1,
            BatteryFlag: 8,
            BatteryLifePercent: 99,
            BatteryLifeTime: 3600,
            ..Default::default()
        };
        let r = parse_system_power(&status).unwrap();
        assert_eq!(r.charging, ChargingState::Charging);
        assert_eq!(r.native_eta_minutes, None);
        status.BatteryFlag = 1;
        assert_eq!(
            parse_system_power(&status).unwrap().charging,
            ChargingState::ExternalPower
        );
        status.ACLineStatus = 0;
        assert_eq!(
            parse_system_power(&status).unwrap().native_eta_minutes,
            Some(60)
        );
    }
}
