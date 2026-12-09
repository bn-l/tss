//! What the processor is made of.

/// How many performance cores the machine has, where it says (Apple
/// silicon's `hw.perflevel0.physicalcpu`); none where it doesn't, as on an
/// Intel Mac, or elsewhere.
pub fn performance_cores() -> Option<usize> {
    #[cfg(target_os = "macos")]
    {
        let mut cores: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>();
        // SAFETY: the name is a NUL-terminated string; `cores` and `len`
        // are locals that live through the call, `len` the size of `cores`.
        let r = unsafe {
            libc::sysctlbyname(
                c"hw.perflevel0.physicalcpu".as_ptr(),
                (&raw mut cores).cast(),
                &raw mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (r == 0 && cores > 0).then_some(cores as usize)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod tests {
    #[test]
    fn apple_silicon_says_how_many_performance_cores_it_has() {
        // Act
        let cores = super::performance_cores();

        // Assert
        let all = std::thread::available_parallelism().map_or(1, |n| n.get());
        assert!(cores.is_some_and(|c| c >= 1 && c <= all), "{cores:?} of {all}");
    }
}
