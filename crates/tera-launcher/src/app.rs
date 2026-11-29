use crate::serverlist::{Encoding, Server, ServerList, TextEncoding};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::net::Ipv4Addr;
use std::os::windows::ffi::OsStrExt;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, TranslateMessage, MSG, WM_COPYDATA, WM_DESTROY, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW,
};

const CLASS_NAME: &str = "LAUNCHER_CLASS";
const WINDOW_NAME: &str = "LAUNCHER_WINDOW";
const EVENT_LOG_PATH: &str = "launcher-events.log";

static EVENT_LOG: Mutex<Option<File>> = Mutex::new(None);

fn timestamp() -> String {
    let mut now: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut now) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds
    )
}

fn logln(line: &str) {
    let stamped = format!("[{}] {line}", timestamp());
    println!("{stamped}");
    if let Ok(mut guard) = EVENT_LOG.lock() {
        if let Some(file) = guard.as_mut() {
            let _ = writeln!(file, "{stamped}");
            let _ = file.flush();
        }
    }
}

fn open_event_log() {
    match OpenOptions::new().create(true).append(true).open(EVENT_LOG_PATH) {
        Ok(file) => {
            if let Ok(mut guard) = EVENT_LOG.lock() {
                *guard = Some(file);
            }
            logln("=== nouvelle session launcher ===");
        }
        Err(error) => println!("cannot open {EVENT_LOG_PATH}: {error}"),
    }
}

const EVENT_ACCOUNT_NAME_REQUEST: usize = 1;
const EVENT_ACCOUNT_NAME_REPLY: usize = 2;
const EVENT_TICKET_REQUEST: usize = 3;
const EVENT_TICKET_REPLY: usize = 4;
const EVENT_SERVER_LIST_REQUEST: usize = 5;
const EVENT_SERVER_LIST_REPLY: usize = 6;

fn event_name(id: usize) -> &'static str {
    match id {
        1 => "AccountNameRequest",
        2 => "AccountNameResponse",
        3 => "SessionTicketRequest",
        4 => "SessionTicketResponse",
        5 => "ServerListRequest",
        6 => "ServerListResponse",
        1000 => "GameStart",
        1001 => "EnteredCinematic",
        1002 => "EnteredServerList",
        1003 => "EnteringLobby",
        _ => "Unknown",
    }
}

fn describe_game_state(id: usize, payload: &[u8]) {
    let _ = id;
    if payload.len() == 4 {
        let value = i32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        logln(&format!("   argument = {value} (0x{value:08x})"));
    }
}

pub struct Config {
    pub account: String,
    pub ticket: String,
    pub host: String,
    pub port: u16,
    pub server_name: String,
    pub game: String,
    pub language: String,
    pub serverlist: Option<Vec<u8>>,
    pub proxy: Option<(Ipv4Addr, u16)>,
    pub language_id: i32,
    pub probe: bool,
    pub login: Option<String>,
    pub password: Option<String>,
    pub account_url: String,
    pub host_explicit: bool,
    pub update: bool,
    pub game_root: String,
    pub hashfile_url: String,
    pub threads: usize,
}

impl Config {
    fn from_arguments() -> Self {
        let mut config = Self {
            account: "10000".into(),
            ticket: "0123456789abcdef0123456789abcdef".into(),
            host: "127.0.0.1".into(),
            port: 10001,
            server_name: "Local".into(),
            game: String::new(),
            language: "EUR".into(),
            serverlist: None,
            proxy: None,
            language_id: 1,
            probe: false,
            login: None,
            password: None,
            account_url: "http://218.161.48.90:8090".into(),
            host_explicit: false,
            update: false,
            game_root: String::new(),
            hashfile_url: "http://218.161.48.90:8090/public/files/hash-file.json".into(),
            threads: 8,
        };
        let arguments: Vec<String> = std::env::args().collect();
        config.probe = arguments.iter().any(|value| value == "--probe");
        config.update = arguments.iter().any(|value| value == "--update");
        for pair in arguments.windows(2) {
            match pair[0].as_str() {
                "--account" => config.account = pair[1].clone(),
                "--ticket" => config.ticket = pair[1].clone(),
                "--login" => config.login = Some(pair[1].clone()),
                "--password" => config.password = Some(pair[1].clone()),
                "--account-url" => config.account_url = pair[1].clone(),
                "--host" => {
                    config.host = pair[1].clone();
                    config.host_explicit = true;
                }
                "--port" => config.port = pair[1].parse().unwrap_or(10001),
                "--server-name" => config.server_name = pair[1].clone(),
                "--proxy" => {
                    if let Some((host, port)) = pair[1].rsplit_once(':') {
                        if let (Ok(address), Ok(port)) = (host.parse::<Ipv4Addr>(), port.parse::<u16>()) {
                            config.proxy = Some((address, port));
                        }
                    }
                }
                "--game" => config.game = pair[1].clone(),
                "--game-root" => config.game_root = pair[1].clone(),
                "--hashfile-url" => config.hashfile_url = pair[1].clone(),
                "--threads" => config.threads = pair[1].parse().unwrap_or(8),
                "--language" => config.language = pair[1].clone(),
                "--language-id" => config.language_id = pair[1].parse().unwrap_or(1),
                "--serverlist" => {
                    config.serverlist = std::fs::read(&pair[1])
                        .map_err(|error| println!("cannot read {}: {error}", pair[1]))
                        .ok()
                }
                _ => {}
            }
        }
        config
    }

    fn resolve(&mut self) -> Result<(), String> {
        let Some(user) = self.login.clone() else {
            return Ok(());
        };
        let password = self.password.clone().unwrap_or_default();
        logln(&format!("connecting to account {user} ..."));
        let session = tera_launcher_core::login::login(&self.account_url, &user, &password)?;
        logln(&format!(
            "signed in: UserNo={} UserName={} characters=[{}]",
            session.user_no, session.user_name, session.character_count
        ));
        self.account = session.user_no.to_string();
        self.ticket = session.auth_key;
        if !self.host_explicit {
            match tera_launcher_core::login::server_list(&self.account_url) {
                Ok(servers) => match servers.into_iter().next() {
                    Some(server) => {
                        logln(&format!(
                            "server {} ({}) at {}:{}",
                            server.name, server.id, server.address, server.port
                        ));
                        self.host = server.address;
                        self.port = server.port;
                        self.server_name = server.name;
                    }
                    None => logln("server list empty, keeping default host/port"),
                },
                Err(error) => logln(&format!("server list unavailable: {error}")),
            }
        }
        Ok(())
    }

    fn server_list(&self, language: i32, encoding: Encoding) -> Vec<u8> {
        let mut servers = vec![Server::local(
            1,
            &self.server_name,
            self.address(),
            self.port,
            language,
        )];
        if let Some((address, port)) = self.proxy {
            servers.push(Server::local(
                2,
                &format!("{}(Meow)", self.server_name),
                address,
                port,
                language,
            ));
        }
        ServerList {
            servers,
            last_played_id: 1,
            unknown: 0,
        }
        .encode(&encoding)
    }

    fn candidates(&self) -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("A every field emitted, utf-16, lang 1", self.server_list(1, Encoding::TERA)),
            ("B lang 0", self.server_list(0, Encoding::TERA)),
            ("C lang 2", self.server_list(2, Encoding::TERA)),
            (
                "D proto3 defaults, empty popup skipped",
                self.server_list(1, Encoding::PROTO3_DEFAULTS),
            ),
            (
                "E nul-terminated utf-16 strings",
                self.server_list(1, Encoding::TERA.nul_terminated()),
            ),
            (
                "F utf-8 strings",
                self.server_list(1, Encoding::TERA.with_text(TextEncoding::Utf8)),
            ),
        ]
    }

    fn address(&self) -> Ipv4Addr {
        self.host.parse().unwrap_or(Ipv4Addr::LOCALHOST)
    }
}

static CONFIG: std::sync::OnceLock<Config> = std::sync::OnceLock::new();
static ATTEMPT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

fn utf16_payload(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

unsafe fn reply(target: HWND, source: HWND, event: usize, payload: &[u8]) {
    let data = COPYDATASTRUCT {
        dwData: event,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr() as *mut _,
    };
    let result = SendMessageW(
        target,
        WM_COPYDATA,
        source as WPARAM,
        &data as *const _ as LPARAM,
    );
    logln(&format!(
        "-> event {event} (0x{event:04x}, {}), {} bytes, result {result}",
        event_name(event),
        payload.len()
    ));
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COPYDATA => {
            let data = &*(lparam as *const COPYDATASTRUCT);
            let sender = wparam as HWND;
            let payload = if data.cbData == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize).to_vec()
            };
            logln(&format!(
                "<- event {} (0x{:04x}, {}), {} bytes",
                data.dwData,
                data.dwData,
                event_name(data.dwData),
                payload.len()
            ));
            if data.dwData == EVENT_SERVER_LIST_REQUEST && payload.len() == 4 {
                let id = i32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                logln(&format!("   last played server requested = {id}"));
            }
            if data.dwData >= 1000 {
                describe_game_state(data.dwData, &payload);
            }
            if !payload.is_empty() {
                let hex: Vec<String> = payload
                    .iter()
                    .take(64)
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                logln(&format!("   hex  {}", hex.join(" ")));
                let text: String = payload
                    .iter()
                    .take(160)
                    .map(|byte| {
                        if byte.is_ascii_graphic() || *byte == b' ' {
                            *byte as char
                        } else {
                            '.'
                        }
                    })
                    .collect();
                logln(&format!("   text {text}"));
                if payload.len() >= 2 && payload.len() % 2 == 0 {
                    let units: Vec<u16> = payload
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| u16::from_le_bytes(*pair))
                        .take(80)
                        .collect();
                    let wide = String::from_utf16_lossy(&units);
                    if wide.chars().filter(|c| c.is_ascii_graphic()).count() > units.len() / 2 {
                        logln(&format!("   utf16 {wide}"));
                    }
                }
            }
            let config = CONFIG.get().expect("config");
            match data.dwData {
                EVENT_ACCOUNT_NAME_REQUEST => {
                    reply(
                        sender,
                        window,
                        EVENT_ACCOUNT_NAME_REPLY,
                        &utf16_payload(&config.account),
                    );
                }
                EVENT_TICKET_REQUEST => {
                    reply(
                        sender,
                        window,
                        EVENT_TICKET_REPLY,
                        config.ticket.as_bytes(),
                    );
                }
                EVENT_SERVER_LIST_REQUEST => {
                    let payload = if let Some(custom) = &config.serverlist {
                        println!("   serving {} bytes from --serverlist", custom.len());
                        custom.clone()
                    } else if config.probe {
                        let candidates = config.candidates();
                        let index = ATTEMPT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                            % candidates.len();
                        let (label, payload) = &candidates[index];
                        println!("   probing candidate {label} ({} bytes)", payload.len());
                        payload.clone()
                    } else {
                        let payload = config.server_list(config.language_id, Encoding::TERA);
                        println!(
                            "   serving {} at {}:{} ({} bytes)",
                            config.server_name,
                            config.host,
                            config.port,
                            payload.len()
                        );
                        payload
                    };
                    reply(sender, window, EVENT_SERVER_LIST_REPLY, &payload);
                }
                other => println!("   (no reply for event {other})"),
            }
            1
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

unsafe fn spawn_game(config: &Config) -> Result<(), String> {
    if config.game.is_empty() {
        println!("no --game given, waiting for a client that is already running");
        return Ok(());
    }
    let command = format!("\"{}\" -LANGUAGEEXT={}", config.game, config.language);
    let mut command = wide(&command);
    let mut startup: STARTUPINFOW = std::mem::zeroed();
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut information: PROCESS_INFORMATION = std::mem::zeroed();
    let directory = std::path::Path::new(&config.game)
        .parent()
        .map(|value| wide(&value.to_string_lossy()));
    let created = CreateProcessW(
        std::ptr::null(),
        command.as_mut_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        0,
        0,
        std::ptr::null(),
        directory
            .as_ref()
            .map(|value| value.as_ptr())
            .unwrap_or(std::ptr::null()),
        &startup,
        &mut information,
    );
    if created == 0 {
        return Err("CreateProcessW failed".into());
    }
    println!("launched {} (pid {})", config.game, information.dwProcessId);
    Ok(())
}

pub fn run() -> Result<(), String> {
    let mut config = Config::from_arguments();
    open_event_log();
    config.resolve()?;

    if config.game.is_empty() && !config.game_root.is_empty() {
        config.game = std::path::Path::new(&config.game_root)
            .join("Binaries")
            .join("Tera.exe")
            .to_string_lossy()
            .into_owned();
    }

    if config.update {
        let root = if !config.game_root.is_empty() {
            Some(std::path::PathBuf::from(&config.game_root))
        } else {
            std::path::Path::new(&config.game)
                .parent()
                .and_then(|binaries| binaries.parent())
                .map(std::path::Path::to_path_buf)
        };
        let root = root.ok_or("cannot determine game folder for --update")?;
        logln(&format!("updating game in {}", root.display()));
        let start = std::time::Instant::now();
        let last = std::sync::atomic::AtomicU64::new(0);
        let report = |snapshot: tera_launcher_core::patch::Snapshot| {
            let now = start.elapsed().as_millis() as u64;
            if now.saturating_sub(last.swap(now, std::sync::atomic::Ordering::Relaxed)) < 1000 {
                return;
            }
            let percent = if snapshot.total_bytes > 0 {
                100.0 * snapshot.downloaded_bytes as f64 / snapshot.total_bytes as f64
            } else {
                0.0
            };
            logln(&format!(
                "  {percent:5.1}%  {}/{} files  {:.2}/{:.2} GB  {}",
                snapshot.files_done,
                snapshot.total_files,
                snapshot.downloaded_bytes as f64 / 1e9,
                snapshot.total_bytes as f64 / 1e9,
                snapshot.current
            ));
        };
        let stats = tera_launcher_core::patch::run(&root, &config.hashfile_url, config.threads, &|line| logln(line), &report)?;
        logln(&format!(
            "update done: {:.2} GB received, {} files, {} resumes, {} failures, {:.0}s",
            stats.downloaded_bytes as f64 / 1e9,
            stats.files_done,
            stats.retries,
            stats.hash_failures,
            stats.seconds
        ));
        if stats.hash_failures > 0 {
            logln("some files failed; run --update again to resume");
        }
    }

    logln(&format!(
        "serving {}:{} as \"{}\" for account {}",
        config.host, config.port, config.server_name, config.account
    ));
    unsafe {
        let _ = CONFIG.set(config);
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS_NAME);
        let title = wide(WINDOW_NAME);
        let mut descriptor: WNDCLASSEXW = std::mem::zeroed();
        descriptor.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        descriptor.lpfnWndProc = Some(window_procedure);
        descriptor.hInstance = instance;
        descriptor.lpszClassName = class.as_ptr();
        if RegisterClassExW(&descriptor) == 0 {
            return Err("RegisterClassExW failed".into());
        }
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            320,
            200,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            return Err("CreateWindowExW failed".into());
        }
        println!("registered {CLASS_NAME} / {WINDOW_NAME}");
        spawn_game(CONFIG.get().expect("config"))?;

        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}
