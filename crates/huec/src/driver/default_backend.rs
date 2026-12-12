use super::Backend;

/// Only used after both CLI and manifest backend overrides have been considered.
/// Keep the hosted platform set in sync with native::cranelift::emit.
pub(super) fn select(firmware: bool, ape: bool) -> Backend {
    if !firmware
        && !ape
        && cfg!(all(
            target_arch = "x86_64",
            any(windows, target_os = "linux")
        ))
    {
        Backend::Cranelift
    } else {
        Backend::C
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_targets_do_not_inherit_the_host_backend() {
        assert!(select(true, false) == Backend::C);
        assert!(select(false, true) == Backend::C);
    }
}
