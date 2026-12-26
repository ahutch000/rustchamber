#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use rchamber_ui::RustChamber;
use tracing_subscriber::EnvFilter;

mod platform;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == rchamber_ext::WORKER_FLAG) {
        std::process::exit(rchamber_ext::serve_stdio());
    }
    let cli = args
        .get(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V" || arg == "ext");
    if cli {
        #[cfg(windows)]
        attach_parent_console();
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!("RustChamber {}", app_version());
        return Ok(());
    }
    if args.get(1).is_some_and(|arg| arg == "ext") && args.get(2).is_some_and(|arg| arg == "check")
    {
        let Some(path) = args.get(3) else {
            eprintln!("usage: rchamber ext check <folder>");
            std::process::exit(2);
        };
        match rchamber_ext::check_package(&rchamber_ext::expand_home(std::path::Path::new(path))) {
            Ok(report) => {
                println!("{} {} ({})", report.name, report.version, report.id);
                if report.capabilities.is_empty() {
                    println!("permissions: none");
                } else {
                    println!("permissions: {}", report.capabilities.join(", "));
                }
                if report.methods.is_empty() {
                    println!("methods: none");
                } else {
                    println!("methods: {}", report.methods.join(", "));
                }
                for warning in report.warnings {
                    println!("warning: {warning}");
                }
                println!("ready");
            }
            Err(error) => {
                eprintln!("invalid extension: {error}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::new(
                "warn,rchamber=debug,rchamber_app=debug,rchamber_ui=debug,rchamber_api=debug",
            )
        }))
        .with_target(false)
        .compact()
        .init();

    let screenshot = std::env::var_os("RCHAMBER_SCREENSHOT").is_some();
    platform::apply_scale_override();
    let mut size = [1320.0, 860.0];
    if let Ok(value) = std::env::var("RCHAMBER_WINDOW")
        && let Some((width, height)) = value.split_once('x')
        && let (Ok(width), Ok(height)) = (width.parse(), height.parse())
    {
        size = [width, height];
    }
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("RustChamber")
        .with_icon(rchamber_ui::app_icon::app_icon())
        .with_inner_size(size)
        .with_min_inner_size([900.0, 600.0])
        .with_app_id("dev.rustchamber.RustChamber");
    if cfg!(target_os = "macos") {
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }
    if screenshot {
        viewport = viewport
            .with_position([-12000.0, -12000.0])
            .with_active(false)
            .with_taskbar(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        persist_window: !screenshot,
        ..Default::default()
    };

    eframe::run_native(
        "RustChamber",
        options,
        Box::new(|cc| Ok(Box::new(RustChamber::new(cc)))),
    )
}

fn app_version() -> &'static str {
    option_env!("RCHAMBER_VERSION")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

#[cfg(windows)]
fn attach_parent_console() {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut std::ffi::c_void,
            creation: u32,
            flags: u32,
            template: isize,
        ) -> isize;
        fn GetStdHandle(which: u32) -> isize;
        fn SetStdHandle(which: u32, handle: isize) -> i32;
    }

    let valid = |handle: isize| handle != 0 && handle != INVALID_HANDLE_VALUE;
    let open_console = |name: &str, access: u32| -> isize {
        let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
        unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                0,
            )
        }
    };
    // AttachConsole does not reliably leave this process's standard handles
    // alone. Without valid handles bound to CONOUT$, `rchamber --version` and
    // `rchamber ext check` print nothing in a release build (which uses the
    // windows subsystem). Piped or redirected streams keep their handle.
    unsafe {
        let stdin = GetStdHandle(STD_INPUT_HANDLE);
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        let stderr = GetStdHandle(STD_ERROR_HANDLE);
        let stdin_missing = !valid(stdin);
        let stdout_missing = !valid(stdout);
        let stderr_missing = !valid(stderr);
        if !(stdin_missing || stdout_missing || stderr_missing) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        if !stdin_missing {
            SetStdHandle(STD_INPUT_HANDLE, stdin);
        }
        if !stdout_missing {
            SetStdHandle(STD_OUTPUT_HANDLE, stdout);
        }
        if !stderr_missing {
            SetStdHandle(STD_ERROR_HANDLE, stderr);
        }
        if stdout_missing || stderr_missing {
            let output = open_console("CONOUT$", GENERIC_READ | GENERIC_WRITE);
            if valid(output) {
                if stdout_missing {
                    SetStdHandle(STD_OUTPUT_HANDLE, output);
                }
                if stderr_missing {
                    SetStdHandle(STD_ERROR_HANDLE, output);
                }
            }
        }
        if stdin_missing {
            let input = open_console("CONIN$", GENERIC_READ | GENERIC_WRITE);
            if valid(input) {
                SetStdHandle(STD_INPUT_HANDLE, input);
            }
        }
    }
}
