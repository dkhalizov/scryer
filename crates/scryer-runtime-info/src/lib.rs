use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinaryLane {
    Portable,
    Haswell,
    Arm64Optimized,
}

impl BinaryLane {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Portable => "portable",
            Self::Haswell => "haswell",
            Self::Arm64Optimized => "arm64_optimized",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "portable" => Some(Self::Portable),
            "haswell" => Some(Self::Haswell),
            "arm64_optimized" => Some(Self::Arm64Optimized),
            _ => None,
        }
    }

    pub const fn binary_class(self) -> BinaryClass {
        match self {
            Self::Portable => BinaryClass::Portable,
            Self::Haswell | Self::Arm64Optimized => BinaryClass::Optimized,
        }
    }
}

impl fmt::Display for BinaryLane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinaryClass {
    Portable,
    Optimized,
}

impl BinaryClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Portable => "portable",
            Self::Optimized => "optimized",
        }
    }
}

impl fmt::Display for BinaryClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn determine_build_lane(_target_arch: &str, _target_features: &str) -> BinaryLane {
    BinaryLane::Portable
}

pub fn validate_build_lane_assertion(
    asserted: Option<&str>,
    derived: BinaryLane,
) -> Result<BinaryLane, String> {
    let Some(raw) = asserted.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(derived);
    };
    let asserted_lane = BinaryLane::parse(raw).ok_or_else(|| {
        format!(
            "invalid SCRYER_BUILD_LANE '{raw}'; expected one of portable, haswell, arm64_optimized"
        )
    })?;
    if asserted_lane != derived {
        return Err(format!(
            "SCRYER_BUILD_LANE asserted '{asserted_lane}', but target arch/features derive '{derived}'"
        ));
    }
    Ok(derived)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_lane_is_portable_without_required_x86_features() {
        let lane = determine_build_lane("x86_64", "sse2,ssse3,popcnt");
        assert_eq!(lane, BinaryLane::Portable);
    }

    #[test]
    fn build_lane_derives_portable_even_with_required_x86_features() {
        let lane = determine_build_lane(
            "x86_64",
            "avx,avx2,bmi1,bmi2,f16c,fma,lzcnt,movbe,pclmulqdq,popcnt,rdrand,sse3,sse4.1,sse4.2,ssse3,xsave,xsaveopt",
        );
        assert_eq!(lane, BinaryLane::Portable);
        assert_eq!(lane.binary_class(), BinaryClass::Portable);
    }

    #[test]
    fn build_lane_derives_portable_even_with_required_arm_features() {
        let lane = determine_build_lane("aarch64", "aes,crc,dotprod,fp16,lse,neon,rdm,sha2");
        assert_eq!(lane, BinaryLane::Portable);
    }

    #[test]
    fn validate_build_lane_assertion_accepts_matching_portable_lane() {
        let lane =
            validate_build_lane_assertion(Some("portable"), BinaryLane::Portable).expect("match");
        assert_eq!(lane, BinaryLane::Portable);
    }

    #[test]
    fn validate_build_lane_assertion_rejects_invalid_value() {
        let error = validate_build_lane_assertion(Some("banana"), BinaryLane::Portable)
            .expect_err("invalid assertion");
        assert!(error.contains("invalid SCRYER_BUILD_LANE"));
    }

    #[test]
    fn validate_build_lane_assertion_rejects_mismatch() {
        let haswell_error = validate_build_lane_assertion(Some("haswell"), BinaryLane::Portable)
            .expect_err("haswell mismatch");
        assert!(haswell_error.contains("asserted 'haswell'"));
        assert!(haswell_error.contains("derive 'portable'"));

        let arm_error =
            validate_build_lane_assertion(Some("arm64_optimized"), BinaryLane::Portable)
                .expect_err("arm64 mismatch");
        assert!(arm_error.contains("asserted 'arm64_optimized'"));
        assert!(arm_error.contains("derive 'portable'"));
    }
}
