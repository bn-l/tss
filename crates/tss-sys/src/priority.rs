//! Background priority for scan threads (`--background`, plan section 4.5):
//! the scan yields the disk and the processor to everything else.
//!
//! - macOS: the background quality-of-service class, which throttles the
//!   thread's disk I/O as well and keeps it off the performance cores.
//!   Setting the throttled I/O policy too, with `setiopolicy_np`, cleared
//!   the class again.
//! - Linux: the idle I/O class, which gets the disk only when nobody else
//!   wants it, and the lowest CPU priority (`nice` 19). Both apply to the
//!   calling thread alone, so the engine and the interface stay responsive.

/// Lowers the calling thread's priority, as far as the OS allows. A thread
/// left at its priority is only faster, so failures are ignored.
pub fn background_this_thread() {
    #[cfg(target_os = "macos")]
    macos::background();
    #[cfg(target_os = "linux")]
    linux::background();
}

#[cfg(target_os = "macos")]
mod macos {
    pub(super) fn background() {
        // SAFETY: the call changes only the calling thread's own class, and
        // takes no pointers.
        unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0) };
    }
}

#[cfg(target_os = "linux")]
mod linux {
    /// From `<linux/ioprio.h>`, which neither libc nor linux-raw-sys has.
    const IOPRIO_CLASS_SHIFT: libc::c_int = 13;
    const IOPRIO_CLASS_IDLE: libc::c_int = 3;
    const IOPRIO_WHO_PROCESS: libc::c_int = 1;

    pub(super) fn background() {
        // SAFETY: `ioprio_set` takes three integers; who 0 is the calling
        // thread, whose I/O class is all it changes.
        unsafe {
            libc::syscall(
                libc::SYS_ioprio_set,
                IOPRIO_WHO_PROCESS,
                0,
                IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
            );
        }
        // On Linux a priority set for "this process" belongs to the calling
        // thread only.
        let _ = rustix::process::setpriority_process(None, 19);
    }
}

/// Only macOS and Linux have a priority to read back.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn a_background_thread_reports_the_lowest_class_it_was_given() {
        // Arrange and act, on a thread of its own so the test's runner keeps
        // its priority.
        let class = std::thread::spawn(|| {
            background_this_thread();
            current()
        })
        .join()
        .expect("the thread ran");

        // Assert
        #[cfg(target_os = "macos")]
        assert_eq!(class, libc::qos_class_t::QOS_CLASS_BACKGROUND as u32);
        #[cfg(target_os = "linux")]
        assert_eq!(class, (19, 3));
    }

    /// The calling thread's quality-of-service class.
    #[cfg(target_os = "macos")]
    fn current() -> u32 {
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: both pointers are to locals that live through the call.
        unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &raw mut class, &raw mut relative) };
        class as u32
    }

    /// The calling thread's nice value and I/O class.
    #[cfg(target_os = "linux")]
    fn current() -> (i32, libc::c_long) {
        let nice = rustix::process::getpriority_process(None).expect("getpriority");
        // SAFETY: `ioprio_get` takes two integers; who 0 is this thread.
        let ioprio = unsafe { libc::syscall(libc::SYS_ioprio_get, 1, 0) };
        (nice, ioprio >> 13)
    }
}
