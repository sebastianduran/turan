//! Un panel = un shell real dentro de un PTY (ConPTY en Windows) + un emulador vt100.
//! Un hilo lector por panel alimenta el parser; el hilo de UI solo dibuja.

use anyhow::{Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

pub struct Pane {
    pub parser: Arc<Mutex<vt100::Parser>>,
    writer: SharedWriter,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    pub pid: Option<u32>,
    last_output: Arc<Mutex<Instant>>,
    exited: Arc<AtomicBool>,
    size: (u16, u16),
    /// Líneas desplazadas hacia atrás en el historial (0 = en vivo).
    pub scroll: usize,
    /// Comando lanzado al abrir (para guardar el workspace).
    pub command: Option<String>,
    /// Identificador único que el panel exporta como `TURAN_PANE`.
    pub key: String,
}

pub struct SpawnOpts<'a> {
    pub shell: &'a str,
    pub args: &'a [String],
    pub cwd: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub rows: u16,
    pub cols: u16,
    pub scrollback: usize,
    pub command: Option<String>,
}

impl Pane {
    pub fn spawn(o: SpawnOpts<'_>, wake: SyncSender<()>) -> Result<Self> {
        let rows = o.rows.max(2);
        let cols = o.cols.max(10);
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("no se pudo abrir el PTY")?;

        let mut cmd = CommandBuilder::new(o.shell);
        cmd.args(o.args);
        if o.cwd.is_dir() {
            cmd.cwd(o.cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "turan");
        cmd.env("TURAN", "1");
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let key = format!(
            "{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        cmd.env("TURAN_PANE", &key);
        for (k, v) in o.env {
            cmd.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("no se pudo lanzar el shell '{}'", o.shell))?;
        drop(pair.slave);
        let pid = child.process_id();

        let mut reader = pair.master.try_clone_reader()?;
        let writer: SharedWriter = Arc::new(Mutex::new(pair.master.take_writer()?));
        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, o.scrollback)));
        let last_output = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(60)));
        let exited = Arc::new(AtomicBool::new(false));

        {
            let parser = parser.clone();
            let writer = writer.clone();
            let last = last_output.clone();
            let exited = exited.clone();
            std::thread::Builder::new()
                .name("turan-pty-reader".into())
                .spawn(move || {
                    let mut buf = [0u8; 16 * 1024];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let data = &buf[..n];
                                let reply = {
                                    let mut p = parser.lock().unwrap();
                                    p.process(data);
                                    answer_queries(data, p.screen())
                                };
                                if let Some(r) = reply {
                                    let _ = writer.lock().unwrap().write_all(&r);
                                }
                                *last.lock().unwrap() = Instant::now();
                                let _ = wake.try_send(());
                            }
                        }
                    }
                    exited.store(true, Ordering::SeqCst);
                    let _ = wake.try_send(());
                })?;
        }

        let pane = Self {
            parser,
            writer,
            master: pair.master,
            child,
            pid,
            last_output,
            exited,
            size: (rows, cols),
            scroll: 0,
            command: o.command.clone(),
            key,
        };
        if let Some(c) = o.command.as_deref().filter(|c| !c.trim().is_empty()) {
            pane.write(format!("{c}\r").as_bytes());
        }
        Ok(pane)
    }

    pub fn write(&self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }

    /// Entrada del usuario: vuelve a la vista en vivo.
    pub fn input(&mut self, bytes: &[u8]) {
        if self.scroll != 0 {
            self.scroll = 0;
        }
        self.write(bytes);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(2), cols.max(10));
        if self.size == (rows, cols) {
            return;
        }
        self.size = (rows, cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        self.parser.lock().unwrap().set_size(rows, cols);
    }

    pub fn scroll_by(&mut self, delta: isize) {
        let next = (self.scroll as isize + delta).max(0) as usize;
        let mut p = self.parser.lock().unwrap();
        p.set_scrollback(next);
        // vt100 limita al historial disponible.
        self.scroll = p.screen().scrollback();
    }

    pub fn is_exited(&mut self) -> bool {
        self.exited.load(Ordering::SeqCst) || matches!(self.child.try_wait(), Ok(Some(_)))
    }

    pub fn since_output(&self) -> Duration {
        self.last_output.lock().unwrap().elapsed()
    }

    /// Texto de las últimas `lines` líneas con contenido (para detectar "espera input").
    /// Se saltan las líneas en blanco del final: un diálogo arriba de la pantalla cuenta.
    pub fn tail_text(&self, lines: usize) -> String {
        let p = self.parser.lock().unwrap();
        let screen = p.screen();
        let (_, cols) = screen.size();
        let mut rows: Vec<String> = screen.rows(0, cols).collect();
        while rows.last().is_some_and(|r| r.trim().is_empty()) {
            rows.pop();
        }
        let start = rows.len().saturating_sub(lines);
        rows[start..].join("\n")
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser.lock().unwrap().screen().bracketed_paste()
    }

    pub fn application_cursor(&self) -> bool {
        self.parser.lock().unwrap().screen().application_cursor()
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Responde a consultas que algunos programas (y ConPTY) esperan del terminal.
fn answer_queries(data: &[u8], screen: &vt100::Screen) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if contains(data, b"\x1b[6n") {
        let (r, c) = screen.cursor_position();
        out.extend_from_slice(format!("\x1b[{};{}R", r + 1, c + 1).as_bytes());
    }
    if contains(data, b"\x1b[c") || contains(data, b"\x1b[0c") {
        out.extend_from_slice(b"\x1b[?62;22c");
    }
    (!out.is_empty()).then_some(out)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}
