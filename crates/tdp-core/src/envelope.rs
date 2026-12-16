//! Per-class limits every profile is validated against.
//!
//! These are conservative project defaults, NOT AMD specifications. Users can
//! override any field in the config's `[envelope]` section.

use crate::cpu::CpuClass;
use serde::{Deserialize, Serialize};

/// Lowest VDD current limit (A) a profile may set.
pub const MIN_CURRENT_A: u32 = 10;
/// Lowest `SoC` current limit (A) a profile may set.
pub const MIN_SOC_CURRENT_A: u32 = 5;
/// Absolute ceiling for any temperature target, even with overrides.
pub const TEMP_HARD_MAX_C: u32 = 105;
/// Lowest `undervolt_min` allowed, even with overrides.
pub const UNDERVOLT_HARD_MIN: i32 = -50;
/// Default lowest undervolt (Curve Optimizer) offset a profile may set.
pub const DEFAULT_UNDERVOLT_MIN: i32 = -30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub stapm_min_w: u32,
    pub stapm_max_w: u32,
    pub fast_max_w: u32,
    pub temp_min_c: u32,
    pub temp_max_c: u32,
    pub current_max_a: u32,
    pub soc_current_max_a: u32,
    pub undervolt_min: i32,
}

/// The `[envelope]` config section: each field set replaces the class default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stapm_min_w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stapm_max_w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_max_w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_min_c: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_max_c: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_max_a: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soc_current_max_a: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undervolt_min: Option<i32>,
}

impl EnvelopeOverride {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl Envelope {
    /// Default envelope for a mobile class; `None` for desktop/unknown CPUs.
    pub fn for_class(class: CpuClass) -> Option<Self> {
        let (stapm_max_w, fast_max_w, current_max_a, soc_current_max_a) = match class {
            CpuClass::U => (25, 30, 70, 20),
            CpuClass::H => (45, 54, 120, 30),
            CpuClass::Hx => (55, 75, 160, 40),
            CpuClass::Desktop | CpuClass::Unknown => return None,
        };
        Some(Self {
            stapm_min_w: 6,
            stapm_max_w,
            fast_max_w,
            temp_min_c: 60,
            temp_max_c: 95,
            current_max_a,
            soc_current_max_a,
            undervolt_min: DEFAULT_UNDERVOLT_MIN,
        })
    }

    pub fn with_overrides(self, o: &EnvelopeOverride) -> Self {
        Self {
            stapm_min_w: o.stapm_min_w.unwrap_or(self.stapm_min_w),
            stapm_max_w: o.stapm_max_w.unwrap_or(self.stapm_max_w),
            fast_max_w: o.fast_max_w.unwrap_or(self.fast_max_w),
            temp_min_c: o.temp_min_c.unwrap_or(self.temp_min_c),
            temp_max_c: o.temp_max_c.unwrap_or(self.temp_max_c),
            current_max_a: o.current_max_a.unwrap_or(self.current_max_a),
            soc_current_max_a: o.soc_current_max_a.unwrap_or(self.soc_current_max_a),
            undervolt_min: o.undervolt_min.unwrap_or(self.undervolt_min),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_and_unknown_have_no_envelope() {
        assert!(Envelope::for_class(CpuClass::Desktop).is_none());
        assert!(Envelope::for_class(CpuClass::Unknown).is_none());
    }

    #[test]
    fn u_class_matches_documented_defaults() {
        let e = Envelope::for_class(CpuClass::U).unwrap();
        assert_eq!((e.stapm_min_w, e.stapm_max_w, e.fast_max_w), (6, 25, 30));
        assert_eq!(e.temp_max_c, 95);
    }

    #[test]
    fn overrides_replace_only_set_fields() {
        let base = Envelope::for_class(CpuClass::U).unwrap();
        let o = EnvelopeOverride {
            stapm_max_w: Some(28),
            ..Default::default()
        };
        let e = base.with_overrides(&o);
        assert_eq!(e.stapm_max_w, 28);
        assert_eq!(e.fast_max_w, base.fast_max_w);
    }
}
