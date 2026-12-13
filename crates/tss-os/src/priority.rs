//! Thread priorities. The interface's thread goes first, so keys are
//! answered at once however many scan threads keep the processor busy; and
//! with `--background` (plan, section 4.5) the scan yields the disk and the
//! processor to everything else.
//!
//! The interface's, above every other thread of the user's:
//!
//! - macOS: the user-interactive quality-of-service class, an app's main
//!   thread's.
//! - Windows: the highest priority within the process's class.
//! - Linux: none, as only a privileged process may raise a thread's
//!   priority; the scan threads share the processor with it as equals.
//!
//! Background:
//!
//! - macOS: the background quality-of-service class, which throttles the
//!   thread's disk I/O as well and keeps it off the performance cores.
//!   Setting the throttled I/O policy too, with `setiopolicy_np`, cleared
//!   the class again.
//! - Linux: the idle I/O class, which gets the disk only when nobody else
//!   wants it, and the lowest CPU priority (`nice` 19). Both apply to the
//!   calling thread alone, so the engine and the interface stay responsive.
//! - Windows: background processing mode, which lowers the calling
//!   thread's CPU, disk and memory priorities together.

/// How much of the machine a thread's work may take
/// (PLAN_responsive-interface.md, 6.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    /// The interface's: run before any other of the user's threads, as it
    /// only ever works briefly, for a key or a frame.
    Interactive,
    /// As any other thread: work the user waits on (`--duplicates`).
    #[default]
    Normal,
    /// Long work the user is watching, a step below the interface: on
    /// macOS the utility class, which keeps the performance cores and the
    /// disk's full speed; elsewhere as normal, as no measurable difference
    /// was found there.
    Utility,
    /// Work that yields the disk and the processor to everything else
    /// (`--background`).
    Background,
}

/// Lowers the calling thread's priority, as far as the OS allows. A thread
/// left at its priority is only faster, so failures are ignored.
pub fn background_this_thread() {
    set_this_thread(Priority::Background);
}

/// Sets the calling thread's priority to `p`, as far as the OS allows.
pub fn set_this_thread(p: Priority) {
    match p {
        Priority::Interactive => {
            #[cfg(target_os = "macos")]
            macos::set(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE);
            #[cfg(windows)]
            win::highest();
        }
        Priority::Normal => {}
        Priority::Utility => {
            #[cfg(target_os = "macos")]
            macos::set(libc::qos_class_t::QOS_CLASS_UTILITY);
        }
        Priority::Background => {
            #[cfg(target_os = "macos")]
            macos::set(libc::qos_class_t::QOS_CLASS_BACKGROUND);
            #[cfg(target_os = "linux")]
            linux::background();
            #[cfg(windows)]
            win::background();
        }
    }
}

/// The calling thread's priority, as [`set_this_thread`] would have set it.
pub fn of_this_thread() -> Priority {
    #[cfg(target_os = "macos")]
    {
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: both pointers are to locals that live through the call.
        unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &raw mut class, &raw mut relative) };
        match class {
            libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE => Priority::Interactive,
            libc::qos_class_t::QOS_CLASS_BACKGROUND => Priority::Background,
            libc::qos_class_t::QOS_CLASS_UTILITY => Priority::Utility,
            _ => Priority::Normal,
        }
    }
    #[cfg(target_os = "linux")]
    {
        match rustix::process::getpriority_process(None) {
            Ok(19) => Priority::Background,
            _ => Priority::Normal,
        }
    }
    #[cfg(windows)]
    {
        if win::in_background() {
            Priority::Background
        } else {
            Priority::Normal
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        Priority::Normal
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
        THREAD_PRIORITY_HIGHEST,
    };

    pub(super) fn highest() {
        // SAFETY: the calling thread's pseudo-handle, whose priority is all
        // the call changes.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    }

    pub(super) fn background() {
        // SAFETY: the calling thread's pseudo-handle, whose priorities are
        // all the call changes.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    }

    /// Whether the calling thread is in background processing mode.
    /// Windows has no call to ask, but leaving the mode fails unless the
    /// thread is in it: so it is left, and if that worked, entered again.
    pub(super) fn in_background() -> bool {
        // SAFETY: as in `background`.
        let was = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END) } != 0;
        if was {
            background();
        }
        was
    }
}

#[cfg(target_os = "macos")]
mod macos {
    pub(super) fn set(class: libc::qos_class_t) {
        // SAFETY: the call changes only the calling thread's own class, and
        // takes no pointers.
        unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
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
    fn a_thread_reports_the_class_each_priority_gives_it() {
        // Arrange and act, each on a thread of its own so the test's runner
        // keeps its priority.
        let class = |p: Priority| {
            std::thread::spawn(move || {
                set_this_thread(p);
                current()
            })
            .join()
            .expect("the thread ran")
        };
        let at_first = std::thread::spawn(current).join().expect("the thread ran");

        // Assert
        assert_eq!(class(Priority::Normal), at_first, "normal leaves it as it was");
        #[cfg(target_os = "macos")]
        {
            assert_eq!(class(Priority::Utility), libc::qos_class_t::QOS_CLASS_UTILITY as u32);
            assert_eq!(
                class(Priority::Interactive),
                libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE as u32
            );
            // The scan threads the interface starts don't take its class.
            let started_by_interface = std::thread::spawn(|| {
                set_this_thread(Priority::Interactive);
                std::thread::spawn(current).join().expect("the thread ran")
            })
            .join()
            .expect("the thread ran");
            assert_ne!(
                started_by_interface,
                libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE as u32
            );
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(class(Priority::Utility), at_first, "no class on Linux");
            assert_eq!(class(Priority::Interactive), at_first, "nothing to raise it on Linux");
        }
    }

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
