//! macOS microphone authorization state.
//!
//! CoreAudio reports permission failures as opaque stream errors. AVFoundation
//! exposes the user-facing authorization state separately, so the setup screen
//! can explain whether the app has never asked, was denied, or is authorized.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MicPermission {
    NotDetermined,
    Restricted,
    Denied,
    Authorized,
    Unknown,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Unsupported,
}

impl MicPermission {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NotDetermined => "Not requested yet",
            Self::Restricted => "Restricted by system policy",
            Self::Denied => "Denied",
            Self::Authorized => "Authorized",
            Self::Unknown => "Unknown",
            Self::Unsupported => "Unavailable on this platform",
        }
    }

    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::NotDetermined => {
                "Run the microphone test to let macOS ask for access. It may also prompt when capture starts."
            }
            Self::Restricted => {
                "macOS policy prevents microphone access. Check Screen Time, MDM, or privacy settings."
            }
            Self::Denied => {
                "Allow WING AutoEQ in System Settings → Privacy & Security → Microphone, then test again."
            }
            Self::Authorized => {
                "macOS has authorized the app. The capture test still checks the selected device and channel."
            }
            Self::Unknown => {
                "The authorization state could not be read. Run the capture test for the effective result."
            }
            Self::Unsupported => {
                "Microphone authorization reporting is only available in the macOS bundle."
            }
        }
    }

    pub(crate) fn is_denied(self) -> bool {
        matches!(self, Self::Restricted | Self::Denied)
    }
}

#[cfg(target_os = "macos")]
fn current_raw() -> i32 {
    unsafe { wing_microphone_authorization_status() }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn wing_microphone_authorization_status() -> i32;
}

pub(crate) fn current() -> MicPermission {
    #[cfg(target_os = "macos")]
    {
        from_raw(current_raw())
    }
    #[cfg(not(target_os = "macos"))]
    {
        MicPermission::Unsupported
    }
}

fn from_raw(raw: i32) -> MicPermission {
    match raw {
        // AVAuthorizationStatus
        0 => MicPermission::NotDetermined,
        1 => MicPermission::Restricted,
        2 => MicPermission::Denied,
        3 => MicPermission::Authorized,
        _ => MicPermission::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_avfoundation_authorization_values() {
        assert_eq!(from_raw(0), MicPermission::NotDetermined);
        assert_eq!(from_raw(1), MicPermission::Restricted);
        assert_eq!(from_raw(2), MicPermission::Denied);
        assert_eq!(from_raw(3), MicPermission::Authorized);
        assert_eq!(from_raw(-1), MicPermission::Unknown);
    }

    #[test]
    fn denial_is_distinct_from_not_determined() {
        assert!(MicPermission::Denied.is_denied());
        assert!(MicPermission::Restricted.is_denied());
        assert!(!MicPermission::NotDetermined.is_denied());
        assert!(!MicPermission::Authorized.is_denied());
    }
}
