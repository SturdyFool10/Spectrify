//! The GPU runtime in a process of its own.
//!
//! A graphics device belongs to the one engine that made it, and an editor's engine is busy drawing its window, perhaps on another GPU. So the
//! effects can run in a second process: a **host** (the same program started with `--gpu-host`) that owns a hidden window on the GPU of your
//! choice and serves the same few requests [`GpuRuntime`](crate::GpuRuntime) does, over a local TCP connection. The editor talks to it with a
//! [`RemoteGpuRuntime`], which is an [`effects::Runtime`] like any other. Nothing about the effects changes: the same SPIR-V, the same buffers.
//! It also frees the effects from the window: they run at their own rate whatever the window is doing, or whichever GPU it is on.
//!
//! The wire format is length-prefixed binary: a frame is `u32 length`, then a payload. Requests are `u8 kind, u64 sequence, body`; replies are
//! `u64 sequence, u8 ok, body`. The first request on a connection is a hello that carries the token the host was started with.

use effects::{sample_buffers, Compiled, FrameInputs, Runtime, RuntimeError};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const HELLO: u8 = 1;
const LOAD: u8 = 2;
const EVAL: u8 = 3;
/// Starts the host listens: how long the editor waits for it to say where it is.
const STARTUP: Duration = Duration::from_secs(30);
/// The longest a request may take: the same as an in-process runtime's.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FRAME: usize = 1 << 30;

// ---------------------------------------------------------------------------------------------------------------- encoding

#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
    }
    fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    fn f32s(&mut self, v: &[f32]) {
        self.u32(v.len() as u32);
        self.0.reserve(v.len() * 4);
        for x in v {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
    }
}

struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.0.len() < n {
            return Err("a message ended too soon".into());
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn str(&mut self) -> Result<String, String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|e| e.to_string())
    }
    fn f32s(&mut self) -> Result<Vec<f32>, String> {
        let n = self.u32()? as usize;
        let raw = self.take(n.checked_mul(4).ok_or("too many numbers")?)?;
        Ok(raw.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
    }
}

fn write_frame(stream: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    stream.write_all(&frame)
}

fn read_frame(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "a frame that large is not from us"));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok(payload)
}

// ---------------------------------------------------------------------------------------------------------------- the two ends

/// What the host does for the editor: the two things a GPU runtime is asked.
pub trait Gpu {
    fn load(&mut self, spirv: &[u8], label: &str, stateful: bool) -> Result<usize, String>;
    #[allow(clippy::too_many_arguments)]
    fn eval(&mut self, program: usize, stateful: bool, a: Vec<f32>, b: Vec<f32>, globals: Vec<f32>, state: Vec<f32>, samples: usize) -> Result<(Vec<f32>, Vec<f32>), String>;
}

impl Gpu for crate::GpuRuntime {
    fn load(&mut self, spirv: &[u8], label: &str, stateful: bool) -> Result<usize, String> {
        self.load_spirv(spirv, label, stateful)
    }

    fn eval(&mut self, program: usize, stateful: bool, a: Vec<f32>, b: Vec<f32>, globals: Vec<f32>, state: Vec<f32>, samples: usize) -> Result<(Vec<f32>, Vec<f32>), String> {
        self.eval_raw(program, stateful, a, b, globals, state, samples)
    }
}

/// Answers one editor's requests on `stream` until it goes away. `token` must be what the editor says first.
pub fn serve(mut stream: TcpStream, gpu: &mut dyn Gpu, token: &str) -> Result<(), String> {
    let _ = stream.set_nodelay(true);
    let hello = read_frame(&mut stream).map_err(|e| e.to_string())?;
    let mut r = In(&hello);
    if r.u8()? != HELLO || r.u64().is_err() || r.str()? != token {
        return Err("not the editor this host was started for".into());
    }
    loop {
        let frame = match read_frame(&mut stream) {
            Ok(f) => f,
            // the editor closed the connection: this session is over
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof || e.kind() == std::io::ErrorKind::ConnectionReset => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let mut r = In(&frame);
        let (kind, seq) = (r.u8()?, r.u64()?);
        let mut reply = Out::default();
        reply.u64(seq);
        let result: Result<(), String> = (|| {
            match kind {
                LOAD => {
                    let stateful = r.u8()? != 0;
                    let label = r.str()?;
                    let spirv = r.bytes()?;
                    let handle = gpu.load(spirv, &label, stateful)?;
                    reply.u8(1);
                    reply.u32(handle as u32);
                }
                EVAL => {
                    let program = r.u32()? as usize;
                    let stateful = r.u8()? != 0;
                    let samples = r.u32()? as usize;
                    let (a, b, globals, state) = (r.f32s()?, r.f32s()?, r.f32s()?, r.f32s()?);
                    let (colours, state) = gpu.eval(program, stateful, a, b, globals, state, samples)?;
                    reply.u8(1);
                    reply.f32s(&colours);
                    reply.f32s(&state);
                }
                other => return Err(format!("unknown request {other}")),
            }
            Ok(())
        })();
        if let Err(e) = result {
            reply = Out::default();
            reply.u64(seq);
            reply.u8(0);
            reply.str(&e);
        }
        write_frame(&mut stream, &reply.0).map_err(|e| e.to_string())?;
    }
}

/// The editor's end: a [`Runtime`] whose work is done by a host somewhere else.
pub struct RemoteGpuRuntime {
    stream: TcpStream,
    seq: u64,
    stateful: Vec<bool>,
}

impl RemoteGpuRuntime {
    /// Connects to a host listening on `port` of this machine, which was started with `token`.
    pub fn connect(port: u16, token: &str) -> Result<RemoteGpuRuntime, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("could not reach the GPU host: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
        let _ = stream.set_write_timeout(Some(REQUEST_TIMEOUT));
        let mut hello = Out::default();
        hello.u8(HELLO);
        hello.u64(0);
        hello.str(token);
        write_frame(&mut stream, &hello.0).map_err(|e| e.to_string())?;
        Ok(RemoteGpuRuntime { stream, seq: 0, stateful: Vec::new() })
    }

    fn ask(&mut self, kind: u8, body: impl FnOnce(&mut Out)) -> Result<Vec<u8>, String> {
        self.seq += 1;
        let mut req = Out::default();
        req.u8(kind);
        req.u64(self.seq);
        body(&mut req);
        write_frame(&mut self.stream, &req.0).map_err(|e| format!("the GPU host is gone: {e}"))?;
        let frame = read_frame(&mut self.stream).map_err(|e| format!("the GPU host did not answer: {e}"))?;
        let mut r = In(&frame);
        if r.u64()? != self.seq {
            return Err("the GPU host answered a different question".into());
        }
        if r.u8()? == 0 {
            return Err(r.str()?);
        }
        Ok(frame[9..].to_vec())
    }
}

impl Runtime for RemoteGpuRuntime {
    fn name(&self) -> &'static str {
        "gpu"
    }

    fn load(&mut self, c: &Compiled) -> Result<usize, RuntimeError> {
        let body = self
            .ask(LOAD, |o| {
                o.u8(c.program.stateful as u8);
                o.str(&c.program.id);
                o.bytes(&c.spirv);
            })
            .map_err(|e| RuntimeError::Load(format!("effect '{}': {e}", c.program.id)))?;
        let handle = In(&body).u32().map_err(|e| RuntimeError::Load(e))? as usize;
        if self.stateful.len() <= handle {
            self.stateful.resize(handle + 1, false);
        }
        self.stateful[handle] = c.program.stateful;
        Ok(handle)
    }

    fn evaluate(&mut self, handle: usize, plan: &canvas::SamplePlan, inputs: &FrameInputs, params: &[f32], state: &mut Vec<f32>, out: &mut Vec<[f32; 4]>) -> Result<(), RuntimeError> {
        out.clear();
        if plan.is_empty() {
            return Ok(());
        }
        let (a, b) = sample_buffers(plan);
        let globals = inputs.globals(plan, params);
        let stateful = self.stateful.get(handle).copied().unwrap_or(true);
        if stateful {
            effects::fit_state(state, plan.len());
        }
        let body = self
            .ask(EVAL, |o| {
                o.u32(handle as u32);
                o.u8(stateful as u8);
                o.u32(plan.len() as u32);
                o.f32s(&a);
                o.f32s(&b);
                o.f32s(&globals);
                o.f32s(state);
            })
            .map_err(RuntimeError::Run)?;
        let mut r = In(&body);
        let (colours, new_state) = (r.f32s().map_err(RuntimeError::Run)?, r.f32s().map_err(RuntimeError::Run)?);
        *state = new_state;
        out.extend(colours.chunks_exact(4).take(plan.len()).map(|c| [c[0], c[1], c[2], c[3]]));
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------------- the host process

/// The program started as a host. Starts listening, tells the editor where (one line on its standard output), serves one editor after another,
/// and goes when the editor does (its standard input closes). Run it on the main thread: it owns the engine's loop.
pub fn host_main(token: String, adapter: Option<String>) -> std::process::ExitCode {
    use sturdy::prelude::*;
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) => {
            eprintln!("gpu host: cannot listen: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let (gpu, host) = crate::channel();
    let stop = gpu.shutdown_handle();
    {
        let stop = stop.clone();
        std::thread::spawn(move || {
            // the editor going away (even if it crashed) closes our standard input
            let mut sink = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut sink);
            stop.shutdown();
        });
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut session = gpu.session();
            if let Err(e) = serve(stream, &mut session, &token) {
                tracing::warn!(error = %e, "a GPU host session ended badly");
            }
        }
    });
    println!("spectrify-gpu-host {port}");
    let _ = std::io::stdout().flush();
    let mut config = crate::GpuHost::config();
    if let Some(id) = adapter {
        config = config.device_request(sturdy::device::DeviceRequest::new().adapter(id).preference(sturdy::device::DevicePreference::HighPerformance));
    }
    let _ = sturdy::run(config, host);
    std::process::ExitCode::SUCCESS
}

/// A host process that this one started.
pub struct HostProcess {
    child: Child,
    port: u16,
    token: String,
    /// The GPU it was asked to use (`None`: the engine's choice).
    pub adapter: Option<String>,
}

impl HostProcess {
    /// Starts `exe --gpu-host <token> <adapter|->` and waits (up to half a minute: a device takes a moment to come up) until it says where it listens.
    pub fn launch(exe: &std::path::Path, adapter: Option<&str>) -> Result<HostProcess, String> {
        let token = format!("{:016x}{:016x}", rand_u64(), rand_u64());
        let mut child = Command::new(exe)
            .arg("--gpu-host")
            .arg(&token)
            .arg(adapter.unwrap_or("-"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("could not start the GPU host ({}): {e}", exe.display()))?;
        let stdout = child.stdout.take().ok_or("no output from the GPU host")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let mut reader = std::io::BufReader::new(stdout);
            let _ = std::io::BufRead::read_line(&mut reader, &mut line);
            let _ = tx.send(line);
            // keep reading so the host never blocks on a full pipe
            let mut sink = Vec::new();
            let _ = reader.read_to_end(&mut sink);
        });
        let line = rx.recv_timeout(STARTUP).map_err(|_| {
            let _ = child.kill();
            "the GPU host did not start in time".to_string()
        })?;
        let port = line.trim().strip_prefix("spectrify-gpu-host ").and_then(|p| p.parse::<u16>().ok()).ok_or_else(|| {
            let _ = child.kill();
            format!("the GPU host said `{}` instead of where it listens", line.trim())
        })?;
        Ok(HostProcess { child, port, token, adapter: adapter.map(str::to_string) })
    }

    /// Whether the process is still running.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// A new runtime on this host (it forgets the previous one's programs).
    pub fn connect(&self) -> Result<RemoteGpuRuntime, String> {
        RemoteGpuRuntime::connect(self.port, &self.token)
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    // a fresh RandomState is seeded from the operating system
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GPU that adds one to every global and doubles the state: enough to see that everything arrives, in order, and comes back.
    struct Fake {
        loaded: Vec<(String, bool)>,
    }

    impl Gpu for Fake {
        fn load(&mut self, spirv: &[u8], label: &str, stateful: bool) -> Result<usize, String> {
            if spirv.is_empty() {
                return Err("empty shader".into());
            }
            self.loaded.push((label.to_string(), stateful));
            Ok(self.loaded.len() - 1)
        }

        fn eval(&mut self, program: usize, stateful: bool, a: Vec<f32>, b: Vec<f32>, globals: Vec<f32>, state: Vec<f32>, samples: usize) -> Result<(Vec<f32>, Vec<f32>), String> {
            if program >= self.loaded.len() {
                return Err(format!("no program {program}"));
            }
            assert_eq!(a.len(), samples * 4);
            assert_eq!(b.len(), samples * 4);
            let colours = (0..samples).flat_map(|i| [a[i * 4] + globals[0], b[i * 4], globals[1], 1.0]).collect();
            Ok((colours, if stateful { state.iter().map(|x| x * 2.0).collect() } else { state }))
        }
    }

    fn pair(token: &str) -> (std::thread::JoinHandle<Result<(), String>>, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = token.to_string();
        let t = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            serve(stream, &mut Fake { loaded: Vec::new() }, &token)
        });
        (t, port)
    }

    #[test]
    fn numbers_and_text_survive_the_wire() {
        let mut o = Out::default();
        o.u8(7);
        o.u32(70_000);
        o.u64(u64::MAX - 1);
        o.str("héllo");
        o.f32s(&[1.5, -2.25, f32::MAX]);
        o.bytes(&[9, 8, 7]);
        let mut r = In(&o.0);
        assert_eq!((r.u8().unwrap(), r.u32().unwrap(), r.u64().unwrap()), (7, 70_000, u64::MAX - 1));
        assert_eq!(r.str().unwrap(), "héllo");
        assert_eq!(r.f32s().unwrap(), vec![1.5, -2.25, f32::MAX]);
        assert_eq!(r.bytes().unwrap(), &[9, 8, 7]);
        assert!(r.u8().is_err(), "nothing left");
        assert!(In(&[5, 0, 0, 0, 1]).f32s().is_err(), "a list longer than the message");
    }

    #[test]
    fn a_remote_runtime_loads_and_evaluates_through_a_host() {
        let (server, port) = pair("secret");
        let mut rt = RemoteGpuRuntime::connect(port, "secret").unwrap();
        let program = effects::Program::from_source("fx", "//! state\nfloat4 effect(Sample s, inout float4 st) { return 1; }").unwrap();
        let compiled = Compiled { program, spirv: vec![1, 2, 3], wgsl: String::new(), host: None };
        let h = rt.load(&compiled).unwrap();
        assert_eq!(h, 0);
        let mut c = canvas::Canvas::new();
        c.place(canvas::Object::new("s", "f").zone(canvas::Zone::new("z", 0, 0, canvas::ZoneLayout::Line { count: 3, length: 2.0 })));
        let plan = c.plan();
        let inputs = FrameInputs { time: 2.5, dt: 0.016, frame: 1, audio: effects::AudioState::silent(), extras: Default::default() };
        let (mut state, mut out) = (vec![1.0; 12], Vec::new());
        rt.evaluate(h, &plan, &inputs, &[], &mut state, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0][0], plan.positions[0][0] + 2.5, "the sample buffers and the globals (time first) got there");
        assert_eq!(out[1][2], 0.016, "dt is the second global");
        assert_eq!(state, vec![2.0; 12], "the state came back, changed");
        // a stateless program does not change it
        let stateless = Compiled { program: effects::Program::from_source("g", "float4 effect(Sample s) { return 1; }").unwrap(), spirv: vec![1], wgsl: String::new(), host: None };
        let g = rt.load(&stateless).unwrap();
        assert_eq!(g, 1);
        let mut st = vec![5.0; 12];
        rt.evaluate(g, &plan, &inputs, &[], &mut st, &mut out).unwrap();
        assert_eq!(st.len(), 12, "a stateless effect's state is not touched: {st:?}");
        // the host's own refusals come back as errors with their reason
        let bad = Compiled { program: effects::Program::from_source("e", "float4 effect(Sample s) { return 1; }").unwrap(), spirv: vec![], wgsl: String::new(), host: None };
        let err = rt.load(&bad).unwrap_err().to_string();
        assert!(err.contains("empty shader") && err.contains("'e'"), "{err}");
        assert!(rt.evaluate(9, &plan, &inputs, &[], &mut st, &mut out).unwrap_err().to_string().contains("no program 9"));
        drop(rt);
        assert_eq!(server.join().unwrap(), Ok(()), "the session ends cleanly when the editor goes");
    }

    #[test]
    fn a_host_refuses_a_client_that_does_not_know_its_token() {
        let (server, port) = pair("right");
        let mut rt = RemoteGpuRuntime::connect(port, "wrong").unwrap();
        let program = effects::Program::from_source("fx", "float4 effect(Sample s) { return 1; }").unwrap();
        assert!(rt.load(&Compiled { program, spirv: vec![1], wgsl: String::new(), host: None }).is_err());
        assert!(server.join().unwrap().is_err());
    }

    #[test]
    fn a_host_that_is_gone_is_an_error_not_a_hang() {
        let (server, port) = pair("t");
        let mut rt = RemoteGpuRuntime::connect(port, "t").unwrap();
        let program = effects::Program::from_source("fx", "float4 effect(Sample s) { return 1; }").unwrap();
        let c = Compiled { program, spirv: vec![1], wgsl: String::new(), host: None };
        rt.load(&c).unwrap();
        // kill the other end by dropping the server's stream (it ends when the client's next frame is not a request it knows)
        let _ = rt.stream.shutdown(std::net::Shutdown::Both);
        assert!(rt.load(&c).is_err());
        let _ = server.join();
    }
}
