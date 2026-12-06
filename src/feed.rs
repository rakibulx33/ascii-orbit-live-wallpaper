//! Live system sampler: reads /proc once per second into a `Snapshot`.
//!
//! Read-only, never acts on processes, never reads cmdline (it can hold
//! secrets). Parsers are pure functions over text so they are unit tested
//! against fixtures in tests/fixtures/proc.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::net::IpAddr;
use std::os::unix::fs::MetadataExt;
use std::time::Instant;

pub const CAP_HOSTILES: usize = 48;
const CAP_ZOMBIES: usize = 12;
const HOG_CPU: f32 = 15.0; // % of one core
const HOG_SECS: f32 = 3.0;
const LEECH_MEM: f32 = 0.10; // share of RAM held (a big app at rest is not a leech)
const LEECH_GROWTH: f32 = 50.0 * 1024.0 * 1024.0 / 60.0; // B/s
const MINER_IO: f32 = 5.0 * 1024.0 * 1024.0; // B/s
const PHANTOM_SECS: f32 = 5.0;
const COOL_SECS: f32 = 5.0; // hostile stays tagged this long after it calms down
const NET_EVERY: f64 = 5.0;
const MOUNTS_EVERY: f64 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Serialize, Deserialize)]
pub enum Kind {
    Hog,
    Leech,
    Miner,
    Zombie,
    Phantom,
    Intruder,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Hog => "HOG",
            Kind::Leech => "LEECH",
            Kind::Miner => "MINER",
            Kind::Zombie => "ZOMBIE",
            Kind::Phantom => "PHANTOM",
            Kind::Intruder => "INTRUDER",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hostile {
    pub pid: u32,
    pub start: u64,
    pub name: String,
    pub user: String,
    pub kind: Kind,
    pub power: f32,
    pub cpu: f32,
    pub rss: u64,
    pub rss_rate: f32,
    pub io: f32,
    pub threads: u32,
    pub age: f32,
    pub remote: String,
    /// CPU core it last ran on
    #[serde(default)]
    pub core: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MountInfo {
    pub path: String,
    pub total: u64,
    pub used: u64,
    pub io: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub t: f64,
    pub ncores: u32,
    pub cores: Vec<f32>,
    pub cpu: f32,
    pub load1: f32,
    pub mem_total: u64,
    pub mem_used: u64,
    pub mem_cache: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub swap_io: f32,
    pub oom_kills: u64,
    pub psi_cpu: f32,
    pub psi_mem: f32,
    pub psi_io: f32,
    #[serde(default)]
    pub psi_io_base: f32,
    pub net_rx: f32,
    pub net_tx: f32,
    pub mounts: Vec<MountInfo>,
    pub hostiles: Vec<Hostile>,
    pub pids: Vec<u32>,
    pub nprocs: u32,
    pub zombies: u32,
    pub self_cpu: f32,
    pub self_rss: u64,
}

impl Snapshot {
    pub fn mem_frac(&self) -> f32 {
        if self.mem_total == 0 {
            0.0
        } else {
            self.mem_used as f32 / self.mem_total as f32
        }
    }
    pub fn alive(&self, pid: u32) -> bool {
        self.pids.binary_search(&pid).is_ok()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Privacy {
    Off,
    Ips,
    Full,
}

impl Privacy {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Privacy::Ips,
            2 => Privacy::Full,
            _ => Privacy::Off,
        }
    }
}

// ---------------------------------------------------------------- parsers

/// (busy, total) jiffies: index 0 = all cpus, then one per core.
pub fn parse_cpu(s: &str) -> Vec<(u64, u64)> {
    s.lines()
        .take_while(|l| l.starts_with("cpu"))
        .map(|l| {
            let v: Vec<u64> = l
                .split_whitespace()
                .skip(1)
                .filter_map(|x| x.parse().ok())
                .collect();
            let total: u64 = v.iter().take(8).sum();
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            (total - idle.min(total), total)
        })
        .collect()
}

#[derive(Debug, Default, PartialEq)]
pub struct Mem {
    pub total: u64,
    pub avail: u64,
    pub cache: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

pub fn parse_meminfo(s: &str) -> Mem {
    let mut m = Mem::default();
    for l in s.lines() {
        let mut it = l.split_whitespace();
        let (Some(k), Some(v)) = (it.next(), it.next()) else {
            continue;
        };
        let v: u64 = v.parse::<u64>().unwrap_or(0) * 1024;
        match k {
            "MemTotal:" => m.total = v,
            "MemAvailable:" => m.avail = v,
            "Buffers:" | "Cached:" | "SReclaimable:" => m.cache += v,
            "SwapTotal:" => m.swap_total = v,
            "SwapFree:" => m.swap_free = v,
            _ => {}
        }
    }
    m
}

#[derive(Debug, PartialEq)]
pub struct PidStat<'a> {
    pub name: &'a str,
    pub state: u8,
    pub ticks: u64,
    pub threads: u32,
    pub start: u64,
    pub rss_pages: u64,
    /// CPU it last ran on
    pub core: u32,
}

pub fn parse_pid_stat(s: &str) -> Option<PidStat<'_>> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    let name = &s[open + 1..close];
    let mut f = s[close + 1..].split_whitespace();
    let state = f.next()?.as_bytes()[0];
    // fields after state: ppid(0) .. utime(10) stime(11) .. num_threads(16) .. starttime(18) vsize(19) rss(20) .. processor(35)
    let v: Vec<u64> = f.take(36).map(|x| x.parse().unwrap_or(0)).collect();
    if v.len() < 21 {
        return None;
    }
    Some(PidStat {
        name,
        state,
        ticks: v[10] + v[11],
        threads: v[16] as u32,
        start: v[18],
        rss_pages: v[20],
        core: v.get(35).copied().unwrap_or(0) as u32,
    })
}

pub fn parse_net_dev(s: &str) -> (u64, u64) {
    let (mut rx, mut tx) = (0, 0);
    for l in s.lines().skip(2) {
        let Some((name, rest)) = l.split_once(':') else {
            continue;
        };
        if name.trim() == "lo" {
            continue;
        }
        let v: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        if v.len() >= 9 {
            rx += v[0];
            tx += v[8];
        }
    }
    (rx, tx)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sock {
    pub local: IpAddr,
    pub lport: u16,
    pub remote: IpAddr,
    pub rport: u16,
    pub state: u8,
    pub inode: u64,
}

fn parse_addr(s: &str) -> Option<(IpAddr, u16)> {
    let (ip, port) = s.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let ip = if ip.len() == 8 {
        IpAddr::from(u32::from_str_radix(ip, 16).ok()?.to_le_bytes())
    } else if ip.len() == 32 {
        let mut b = [0u8; 16];
        for w in 0..4 {
            let word = u32::from_str_radix(&ip[w * 8..w * 8 + 8], 16).ok()?;
            b[w * 4..w * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        let v6 = std::net::Ipv6Addr::from(b);
        v6.to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6))
    } else {
        return None;
    };
    Some((ip, port))
}

pub fn parse_sockets(s: &str, out: &mut Vec<Sock>) {
    for l in s.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let (Some((local, lport)), Some((remote, rport))) = (parse_addr(f[1]), parse_addr(f[2]))
        else {
            continue;
        };
        let state = u8::from_str_radix(f[3], 16).unwrap_or(0);
        let inode = f[9].parse().unwrap_or(0);
        out.push(Sock {
            local,
            lport,
            remote,
            rport,
            state,
            inode,
        });
    }
}

pub fn is_private(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            v.is_loopback() || v.is_private() || v.is_link_local() || v.is_unspecified()
        }
        IpAddr::V6(v) => {
            let s = v.segments()[0];
            v.is_loopback()
                || v.is_unspecified()
                || (s & 0xffc0) == 0xfe80
                || (s & 0xfe00) == 0xfc00
        }
    }
}

/// Ports a desktop normally talks to; anything else outbound is "unusual".
const COMMON_PORTS: &[u16] = &[
    20, 21, 22, 25, 53, 80, 110, 123, 143, 443, 465, 587, 853, 993, 995, 1935, 3478, 4070, 5222,
    5223, 5228, 8080, 8443, 9418, 19302,
];

/// Suspicious sockets: inbound sessions to our listeners from public IPs,
/// outbound to public IPs on unusual ports, and listeners on all interfaces
/// that were not there at startup. Returns (inode, remote "ip:port" or "listen :port").
pub fn suspicious(socks: &[Sock], baseline: &HashSet<u16>) -> Vec<(u64, String)> {
    let listen: HashSet<u16> = socks
        .iter()
        .filter(|s| s.state == 0x0A)
        .map(|s| s.lport)
        .collect();
    let mut out = Vec::new();
    for s in socks {
        match s.state {
            0x0A if s.local.is_unspecified() && !baseline.contains(&s.lport) => {
                out.push((s.inode, format!("listen :{}", s.lport)))
            }
            0x01 if !is_private(&s.remote) => {
                let inbound = listen.contains(&s.lport);
                if inbound || !COMMON_PORTS.contains(&s.rport) {
                    let dir = if inbound { "<-" } else { "->" };
                    out.push((s.inode, format!("{dir} {}:{}", s.remote, s.rport)))
                }
            }
            _ => {}
        }
    }
    out
}

/// (device, mount path) for real block-device filesystems, one per device.
pub fn parse_mounts(s: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for l in s.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 3
            || !f[0].starts_with("/dev/")
            || f[0].starts_with("/dev/loop")
            || f[2] == "squashfs"
        {
            continue;
        }
        let path = f[1].replace("\\040", " ");
        if path.starts_with("/boot") || path.starts_with("/snap") || path.starts_with("/var/snap") {
            continue;
        }
        match out.iter_mut().find(|(d, _)| d == f[0]) {
            Some(e) if path.len() < e.1.len() => e.1 = path,
            Some(_) => {}
            None => out.push((f[0].to_string(), path)),
        }
    }
    out.truncate(6);
    out
}

/// device name -> sectors read + written.
pub fn parse_diskstats(s: &str) -> HashMap<String, u64> {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 10 {
                return None;
            }
            let rd: u64 = f[5].parse().ok()?;
            let wr: u64 = f[9].parse().ok()?;
            Some((f[2].to_string(), rd + wr))
        })
        .collect()
}

/// "some" line: (avg10, avg300) percent.
pub fn parse_psi(s: &str) -> (f32, f32) {
    let l = s.lines().find(|l| l.starts_with("some")).unwrap_or("");
    let get = |k: &str| {
        l.split_whitespace()
            .find_map(|w| w.strip_prefix(k))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0)
    };
    (get("avg10="), get("avg300="))
}

/// (swap pages in+out, oom kills)
pub fn parse_vmstat(s: &str) -> (u64, u64) {
    let (mut swap, mut oom) = (0, 0);
    for l in s.lines() {
        let mut it = l.split_whitespace();
        match (it.next(), it.next().and_then(|v| v.parse::<u64>().ok())) {
            (Some("pswpin" | "pswpout"), Some(v)) => swap += v,
            (Some("oom_kill"), Some(v)) => oom = v,
            _ => {}
        }
    }
    (swap, oom)
}

// ---------------------------------------------------------------- classifier

#[derive(Debug, Clone, Copy, Default)]
pub struct Vitals {
    pub state: u8,
    pub cpu: f32,
    pub rss: u64,
    pub rss_rate: f32,
    pub io: f32,
    pub hot_s: f32,
    pub d_s: f32,
}

/// Is this process a threat, and how hungry is it (0..1 = share of the machine)?
pub fn classify(v: &Vitals, ncores: u32, mem_total: u64) -> Option<(Kind, f32)> {
    if v.state == b'Z' {
        return Some((Kind::Zombie, 0.01));
    }
    let p_cpu = v.cpu / (100.0 * ncores.max(1) as f32);
    let p_mem = v.rss as f32 / mem_total.max(1) as f32 * 2.5;
    let p_io = v.io / (200.0 * 1024.0 * 1024.0);
    let power = p_cpu.max(p_mem).max(p_io).clamp(0.01, 1.0);
    if v.state == b'D' && v.d_s >= PHANTOM_SECS {
        return Some((Kind::Phantom, power.max(0.04)));
    }
    let mut best: Option<(Kind, f32)> = None;
    let mut pick = |k, p: f32, ok: bool| {
        if ok && best.is_none_or(|(_, bp)| p > bp) {
            best = Some((k, p));
        }
    };
    // the kind is the resource it takes the largest share of, compared fairly
    // (memory's 2.5x weight only sizes the ship, it must not win every tie)
    pick(Kind::Hog, p_cpu, v.cpu >= HOG_CPU && v.hot_s >= HOG_SECS);
    pick(
        Kind::Leech,
        p_mem / 2.5,
        p_mem / 2.5 >= LEECH_MEM || v.rss_rate >= LEECH_GROWTH,
    );
    pick(Kind::Miner, p_io, v.io >= MINER_IO);
    best.map(|(k, _)| (k, power))
}

pub fn tier(power: f32) -> usize {
    match power {
        p if p < 0.02 => 0,
        p if p < 0.06 => 1,
        p if p < 0.12 => 2,
        p if p < 0.25 => 3,
        _ => 4,
    }
}

pub const TIER_NAMES: [&str; 5] = ["SCOUT", "FIGHTER", "FRIGATE", "CRUISER", "DREADNOUGHT"];

// ---------------------------------------------------------------- sampler

struct Prev {
    start: u64,
    ticks: u64,
    io: Option<u64>,
    rss: u64,
    rss_rate: f32,
    hot_s: f32,
    d_s: f32,
    cool_s: f32,
    tag: Option<(Kind, f32)>,
    first: f64,
}

pub struct Sampler {
    t0: Instant,
    last: f64,
    clk: f64,
    page: u64,
    uid: u32,
    me: u32,
    buf: String,
    path: String,
    cpu: Vec<(u64, u64)>,
    prev: HashMap<u32, Prev>,
    users: HashMap<u32, String>,
    net: (u64, u64),
    disk: HashMap<String, u64>,
    mounts: Vec<(String, String, String)>, // dev, path, diskstats name
    mounts_at: f64,
    vm: (u64, u64),
    socks: Vec<Sock>,
    baseline: Option<HashSet<u16>>,
    net_at: f64,
    intruders: Vec<(u32, u64, String)>, // pid (0 = unknown owner), inode, remote
    inode_pid: HashMap<u64, u32>,
    pub privacy: Privacy,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        // SAFETY: plain libc queries with no pointers.
        let (clk, page, uid) = unsafe {
            (
                libc::sysconf(libc::_SC_CLK_TCK) as f64,
                libc::sysconf(libc::_SC_PAGESIZE) as u64,
                libc::getuid(),
            )
        };
        Sampler {
            t0: Instant::now(),
            last: -1.0,
            clk: clk.max(1.0),
            page: page.max(4096),
            uid,
            me: std::process::id(),
            buf: String::with_capacity(8192),
            path: String::with_capacity(64),
            cpu: Vec::new(),
            prev: HashMap::new(),
            users: HashMap::new(),
            net: (0, 0),
            disk: HashMap::new(),
            mounts: Vec::new(),
            mounts_at: -99.0,
            vm: (0, 0),
            socks: Vec::new(),
            baseline: None,
            net_at: -99.0,
            intruders: Vec::new(),
            inode_pid: HashMap::new(),
            privacy: Privacy::Off,
        }
    }

    fn read(&mut self, path: &str) -> bool {
        self.buf.clear();
        fs::File::open(path)
            .and_then(|mut f| f.read_to_string(&mut self.buf))
            .is_ok()
    }

    fn user(&mut self, uid: u32) -> String {
        if self.users.is_empty()
            && let Ok(s) = fs::read_to_string("/etc/passwd")
        {
            for l in s.lines() {
                let f: Vec<&str> = l.split(':').collect();
                if let (Some(n), Some(Ok(u))) = (f.first(), f.get(2).map(|u| u.parse::<u32>())) {
                    self.users.insert(u, n.to_string());
                }
            }
        }
        self.users
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| uid.to_string())
    }

    /// Take one sample. Call about once per second.
    pub fn sample(&mut self) -> Snapshot {
        let now = self.t0.elapsed().as_secs_f64();
        let dt = if self.last < 0.0 {
            1.0
        } else {
            (now - self.last).max(0.05)
        };
        let first = self.last < 0.0;
        self.last = now;
        let mut s = Snapshot {
            t: now,
            ..Default::default()
        };

        // ---- cpu
        if self.read("/proc/stat") {
            let cur = parse_cpu(&self.buf);
            let prev = &self.cpu;
            let pct = |i: usize| -> f32 {
                match (cur.get(i), prev.get(i)) {
                    (Some(c), Some(p)) if c.1 > p.1 => {
                        (c.0.saturating_sub(p.0)) as f32 / (c.1 - p.1) as f32
                    }
                    _ => 0.0,
                }
            };
            let all: Vec<f32> = (0..cur.len()).map(pct).collect();
            s.cpu = all.first().copied().unwrap_or(0.0);
            s.cores = all.get(1..).unwrap_or_default().to_vec();
            self.cpu = cur;
        }
        s.ncores = s.cores.len().max(1) as u32;
        if self.read("/proc/loadavg") {
            s.load1 = self
                .buf
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0);
        }
        // ---- memory, swap, pressure
        if self.read("/proc/meminfo") {
            let m = parse_meminfo(&self.buf);
            s.mem_total = m.total;
            s.mem_used = m.total.saturating_sub(m.avail);
            s.mem_cache = m.cache.min(m.avail);
            s.swap_total = m.swap_total;
            s.swap_used = m.swap_total.saturating_sub(m.swap_free);
        }
        if self.read("/proc/vmstat") {
            let v = parse_vmstat(&self.buf);
            if !first {
                s.swap_io = v.0.saturating_sub(self.vm.0) as f32 / dt as f32;
            }
            s.oom_kills = v.1;
            self.vm = v;
        }
        let psi = |s: &mut Self, f: &str| {
            if s.read(f) {
                parse_psi(&s.buf)
            } else {
                (0.0, 0.0)
            }
        };
        s.psi_cpu = psi(self, "/proc/pressure/cpu").0;
        s.psi_mem = psi(self, "/proc/pressure/memory").0;
        (s.psi_io, s.psi_io_base) = psi(self, "/proc/pressure/io");
        // ---- network
        if self.read("/proc/net/dev") {
            let n = parse_net_dev(&self.buf);
            if !first {
                s.net_rx = n.0.saturating_sub(self.net.0) as f32 / dt as f32;
                s.net_tx = n.1.saturating_sub(self.net.1) as f32 / dt as f32;
            }
            self.net = n;
        }
        // ---- disks
        if now - self.mounts_at > MOUNTS_EVERY {
            self.mounts_at = now;
            if self.read("/proc/mounts") {
                self.mounts = parse_mounts(&self.buf)
                    .into_iter()
                    .map(|(dev, path)| {
                        let real = fs::canonicalize(&dev).ok();
                        let name = real
                            .as_deref()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        (dev, path, name)
                    })
                    .collect();
            }
        }
        let disk = if self.read("/proc/diskstats") {
            parse_diskstats(&self.buf)
        } else {
            HashMap::new()
        };
        for (_, path, name) in &self.mounts {
            let mut m = MountInfo {
                path: path.clone(),
                ..Default::default()
            };
            if let Ok(c) = std::ffi::CString::new(path.as_str()) {
                // SAFETY: c is a valid NUL-terminated path, st is a plain out-struct.
                let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
                if unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0 {
                    m.total = st.f_blocks as u64 * st.f_frsize as u64;
                    m.used = m
                        .total
                        .saturating_sub(st.f_bavail as u64 * st.f_frsize as u64);
                }
            }
            if let (Some(c), Some(p)) = (disk.get(name), self.disk.get(name)) {
                m.io = c.saturating_sub(*p) as f32 * 512.0 / dt as f32;
            }
            s.mounts.push(m);
        }
        self.disk = disk;

        // ---- network threats (every 5 s)
        if now - self.net_at > NET_EVERY {
            self.net_at = now;
            self.scan_net();
        }

        // ---- processes
        self.scan_procs(&mut s, dt, now);
        s
    }

    fn scan_net(&mut self) {
        self.socks.clear();
        for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
            if self.read(f) {
                let buf = std::mem::take(&mut self.buf);
                parse_sockets(&buf, &mut self.socks);
                self.buf = buf;
            }
        }
        let base = self.baseline.get_or_insert_with(|| {
            self.socks
                .iter()
                .filter(|s| s.state == 0x0A)
                .map(|s| s.lport)
                .collect()
        });
        let sus = suspicious(&self.socks, base);
        let want: HashSet<u64> = sus.iter().map(|(i, _)| *i).collect();
        self.inode_pid.retain(|i, _| want.contains(i));
        if want.iter().any(|i| !self.inode_pid.contains_key(i)) {
            self.map_inodes(&want);
            for i in &want {
                self.inode_pid.entry(*i).or_insert(0); // other user's socket: don't rescan every 5 s
            }
        }
        self.intruders = sus
            .into_iter()
            .map(|(inode, r)| (self.inode_pid.get(&inode).copied().unwrap_or(0), inode, r))
            .collect();
    }

    /// socket inode -> pid, own-user processes only (others' fds are unreadable).
    fn map_inodes(&mut self, want: &HashSet<u64>) {
        let Ok(dir) = fs::read_dir("/proc") else {
            return;
        };
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            if e.metadata().map(|m| m.uid()).ok() != Some(self.uid) {
                continue;
            }
            let Ok(fds) = fs::read_dir(e.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                if let Ok(l) = fs::read_link(fd.path()) {
                    let l = l.to_string_lossy();
                    if let Some(i) = l.strip_prefix("socket:[").and_then(|x| x.strip_suffix(']'))
                        && let Ok(i) = i.parse::<u64>()
                        && want.contains(&i)
                    {
                        self.inode_pid.insert(i, pid);
                    }
                }
            }
        }
    }

    fn scan_procs(&mut self, s: &mut Snapshot, dt: f64, now: f64) {
        let Ok(dir) = fs::read_dir("/proc") else {
            return;
        };
        let mut seen: HashSet<u32> = HashSet::with_capacity(self.prev.len());
        let mut hostiles: Vec<Hostile> = Vec::new();
        let uptime = if self.read("/proc/uptime") {
            self.buf
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
        } else {
            0.0
        };
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            s.pids.push(pid);
            self.path.clear();
            let _ = write!(self.path, "/proc/{pid}/stat");
            let path = std::mem::take(&mut self.path);
            let ok = self.read(&path);
            self.path = path;
            if !ok {
                continue;
            }
            let buf = std::mem::take(&mut self.buf);
            let Some(st) = parse_pid_stat(&buf) else {
                self.buf = buf;
                continue;
            };
            let rss = st.rss_pages * self.page;
            if st.state == b'Z' {
                s.zombies += 1;
            }
            seen.insert(pid);
            let fresh = self.prev.get(&pid).is_none_or(|p| p.start != st.start);
            if fresh {
                self.prev.insert(
                    pid,
                    Prev {
                        start: st.start,
                        ticks: st.ticks,
                        io: None,
                        rss,
                        rss_rate: 0.0,
                        hot_s: 0.0,
                        d_s: 0.0,
                        cool_s: 0.0,
                        tag: None,
                        first: now,
                    },
                );
            }
            // a fresh process has prev.ticks == ticks, so its first sample reads 0%
            let cpu =
                st.ticks.saturating_sub(self.prev[&pid].ticks) as f32 / self.clk as f32 / dt as f32
                    * 100.0;
            let (name, state, threads, start, ticks, core) = (
                st.name.to_string(),
                st.state,
                st.threads,
                st.start,
                st.ticks,
                st.core,
            );
            self.buf = buf;
            if pid == self.me {
                s.self_cpu = cpu;
                s.self_rss = rss;
                self.prev.get_mut(&pid).unwrap().ticks = ticks;
                continue;
            }
            // io only for our own processes (others need root)
            let own = e.metadata().map(|m| m.uid()).unwrap_or(u32::MAX);
            let mut io_rate = 0.0;
            if own == self.uid && cpu > 0.5 {
                self.path.clear();
                let _ = write!(self.path, "/proc/{pid}/io");
                let path = std::mem::take(&mut self.path);
                let ok = self.read(&path);
                self.path = path;
                if ok {
                    let mut tot = 0u64;
                    for l in self.buf.lines() {
                        if let Some(v) = l
                            .strip_prefix("read_bytes: ")
                            .or_else(|| l.strip_prefix("write_bytes: "))
                        {
                            tot += v.trim().parse::<u64>().unwrap_or(0);
                        }
                    }
                    let p = self.prev.get_mut(&pid).unwrap();
                    if let Some(old) = p.io {
                        io_rate = tot.saturating_sub(old) as f32 / dt as f32;
                    }
                    p.io = Some(tot);
                }
            }
            let p = self.prev.get_mut(&pid).unwrap();
            let inst = (rss as f32 - p.rss as f32) / dt as f32;
            p.rss_rate += (inst - p.rss_rate) * 0.2;
            p.rss = rss;
            p.ticks = ticks;
            p.hot_s = if cpu >= HOG_CPU {
                p.hot_s + dt as f32
            } else {
                0.0
            };
            p.d_s = if state == b'D' {
                p.d_s + dt as f32
            } else {
                0.0
            };
            let v = Vitals {
                state,
                cpu,
                rss,
                rss_rate: p.rss_rate,
                io: io_rate,
                hot_s: p.hot_s,
                d_s: p.d_s,
            };
            match classify(&v, s.ncores, s.mem_total) {
                Some(t) => {
                    p.tag = Some(t);
                    p.cool_s = 0.0;
                }
                None if p.tag.is_some() => {
                    p.cool_s += dt as f32;
                    if p.cool_s >= COOL_SECS {
                        p.tag = None;
                    }
                }
                None => {}
            }
            if let Some((kind, power)) = p.tag {
                let age = (uptime - start as f64 / self.clk).max(now - p.first) as f32;
                let (rss_rate, uid_owned) = (p.rss_rate, own);
                let user = self.user(uid_owned);
                hostiles.push(Hostile {
                    pid,
                    start,
                    name: self.mask_name(&name, uid_owned),
                    user,
                    kind,
                    power,
                    cpu,
                    rss,
                    rss_rate,
                    io: io_rate,
                    threads,
                    age,
                    remote: String::new(),
                    core,
                });
            }
        }
        self.prev.retain(|pid, _| seen.contains(pid));
        s.pids.sort_unstable();
        s.nprocs = s.pids.len() as u32;

        // network intruders: attach to the owning process, or a ghost ship when the owner is unknown
        for (pid, inode, remote) in self.intruders.clone() {
            let remote = self.mask_remote(&remote);
            if let Some(h) = hostiles.iter_mut().find(|h| pid != 0 && h.pid == pid) {
                h.kind = Kind::Intruder;
                h.power = h.power.max(0.08);
                if h.remote.is_empty() {
                    h.remote = remote;
                }
                continue;
            }
            if hostiles
                .iter()
                .any(|h| h.kind == Kind::Intruder && h.pid == pid && pid != 0)
            {
                continue;
            }
            let (name, user, start) = match self.prev.get(&pid) {
                Some(p) if pid != 0 => {
                    let start = p.start;
                    let name = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
                    (name.trim().to_string(), self.user(self.uid), start)
                }
                _ => ("unknown".to_string(), "?".to_string(), inode),
            };
            hostiles.push(Hostile {
                pid,
                start,
                name,
                user,
                kind: Kind::Intruder,
                power: 0.08,
                cpu: 0.0,
                rss: 0,
                rss_rate: 0.0,
                io: 0.0,
                threads: 0,
                age: 0.0,
                remote,
                core: 0,
            });
        }
        s.hostiles = rank(hostiles);
    }

    fn mask_name(&self, name: &str, uid: u32) -> String {
        if self.privacy == Privacy::Full && uid != self.uid {
            "process".into()
        } else {
            name.into()
        }
    }

    fn mask_remote(&self, r: &str) -> String {
        if self.privacy == Privacy::Off {
            return r.into();
        }
        match r.rsplit_once(':') {
            Some((head, port)) => {
                let dir = head.split(' ').next().unwrap_or("");
                format!("{dir} *.*.*.*:{port}")
            }
            None => r.into(),
        }
    }
}

/// Keep the most dangerous: special kinds first (zombies capped), then by power.
pub fn rank(mut h: Vec<Hostile>) -> Vec<Hostile> {
    let special = |k: Kind| matches!(k, Kind::Intruder | Kind::Phantom);
    h.sort_by(|a, b| {
        special(b.kind)
            .cmp(&special(a.kind))
            .then(b.power.total_cmp(&a.power))
            .then(a.pid.cmp(&b.pid))
    });
    let mut zombies = 0;
    h.retain(|x| {
        if x.kind == Kind::Zombie {
            zombies += 1;
            zombies <= CAP_ZOMBIES
        } else {
            true
        }
    });
    h.truncate(CAP_HOSTILES);
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    const D: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/proc/");
    fn fx(n: &str) -> String {
        fs::read_to_string(format!("{D}{n}")).unwrap()
    }

    #[test]
    fn cpu_deltas() {
        let a = parse_cpu(&fx("stat"));
        let b = parse_cpu(&fx("stat2"));
        assert_eq!(a.len(), 3);
        assert_eq!(a[0], (1500, 9600));
        // core0: busy 750->1050 over total 4800->5100 = 100% busy
        assert_eq!(b[1].0 - a[1].0, 300);
        assert_eq!(b[1].1 - a[1].1, 300);
    }

    #[test]
    fn meminfo() {
        let m = parse_meminfo(&fx("meminfo"));
        assert_eq!(m.total, 16_000_000 * 1024);
        assert_eq!(m.avail, 6_000_000 * 1024);
        assert_eq!(m.cache, 4_000_000 * 1024);
        assert_eq!(m.swap_total - m.swap_free, 1_000_000 * 1024);
    }

    #[test]
    fn pid_stat_with_spaces_in_name() {
        let s = fx("pid_stat");
        let p = parse_pid_stat(&s).unwrap();
        assert_eq!(p.name, "Web Content");
        assert_eq!(p.state, b'R');
        assert_eq!(p.ticks, 1500);
        assert_eq!(p.threads, 84);
        assert_eq!(p.start, 55555);
        assert_eq!(p.rss_pages, 120000);
        assert_eq!(p.core, 3);
        let z = fx("pid_stat_zombie");
        assert_eq!(parse_pid_stat(&z).unwrap().state, b'Z');
        assert!(parse_pid_stat("garbage").is_none());
    }

    #[test]
    fn net_dev_skips_loopback() {
        assert_eq!(parse_net_dev(&fx("net_dev")), (1_000_000, 200_000));
    }

    #[test]
    fn sockets_and_threats() {
        let mut v = Vec::new();
        parse_sockets(&fx("net_tcp"), &mut v);
        assert_eq!(v.len(), 5);
        assert_eq!(v[0].local, "127.0.0.1".parse::<IpAddr>().unwrap());
        assert_eq!(v[0].lport, 631);
        assert_eq!(v[2].remote, "93.184.216.34".parse::<IpAddr>().unwrap());
        assert_eq!(v[2].rport, 443);
        // baseline already has 9999: only the unusual outbound + the inbound session are threats
        let base: HashSet<u16> = [9999].into();
        let s = suspicious(&v, &base);
        let inodes: Vec<u64> = s.iter().map(|x| x.0).collect();
        assert_eq!(inodes, vec![4444, 5555]);
        assert_eq!(s[0].1, "-> 45.11.11.11:7777");
        assert_eq!(s[1].1, "<- 45.12.12.12:54321");
        // a new all-interface listener is a threat too
        let s = suspicious(&v, &HashSet::new());
        assert!(s.iter().any(|x| x.0 == 2222 && x.1 == "listen :9999"));
        assert!(!s.iter().any(|x| x.0 == 1111)); // loopback listener ignored
    }

    #[test]
    fn ipv6_and_mapped() {
        let (ip, port) = parse_addr("0000000000000000FFFF00000100007F:0050").unwrap();
        assert_eq!(ip, "127.0.0.1".parse::<IpAddr>().unwrap());
        assert_eq!(port, 80);
        let (ip, _) = parse_addr("00000000000000000000000001000000:0016").unwrap();
        assert_eq!(ip, "::1".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn mounts_filter() {
        let m = parse_mounts(&fx("mounts"));
        assert_eq!(
            m,
            vec![
                ("/dev/nvme0n1p2".to_string(), "/".to_string()),
                ("/dev/sda1".to_string(), "/media/user/USB".to_string())
            ]
        );
        let d = parse_diskstats(&fx("diskstats"));
        assert_eq!(d["nvme0n1p2"], 4000);
    }

    #[test]
    fn psi_vmstat() {
        assert_eq!(parse_psi(&fx("psi")), (12.5, 1.0));
        assert_eq!(parse_vmstat(&fx("vmstat")), (150, 2));
    }

    #[test]
    fn classifier() {
        let gb = 1u64 << 30;
        let base = Vitals {
            state: b'S',
            ..Default::default()
        };
        assert_eq!(classify(&base, 8, 16 * gb), None);
        assert_eq!(
            classify(
                &Vitals {
                    state: b'Z',
                    ..base
                },
                8,
                16 * gb
            )
            .unwrap()
            .0,
            Kind::Zombie
        );
        // busy but not yet sustained: not a hog
        assert_eq!(
            classify(
                &Vitals {
                    cpu: 90.0,
                    hot_s: 1.0,
                    ..base
                },
                8,
                16 * gb
            ),
            None
        );
        // a big app at rest (6% of RAM, idle) is not a threat; a leak is
        assert_eq!(classify(&Vitals { rss: gb, ..base }, 8, 16 * gb), None);
        let leak = Vitals {
            rss: gb,
            rss_rate: 2.0 * 1024.0 * 1024.0,
            ..base
        };
        assert_eq!(classify(&leak, 8, 16 * gb).unwrap().0, Kind::Leech);
        // half the CPU and 5% of RAM: it is a CPU hog, memory does not win the tie
        let both = Vitals {
            cpu: 400.0,
            hot_s: 5.0,
            rss: gb * 8 / 10,
            ..base
        };
        assert_eq!(classify(&both, 8, 16 * gb).unwrap().0, Kind::Hog);
        let (k, p) = classify(
            &Vitals {
                cpu: 400.0,
                hot_s: 5.0,
                ..base
            },
            8,
            16 * gb,
        )
        .unwrap();
        assert_eq!(k, Kind::Hog);
        assert!((p - 0.5).abs() < 1e-6);
        assert_eq!(tier(p), 4);
        // 2 GB of 16 GB = leech, cruiser
        let (k, p) = classify(
            &Vitals {
                rss: 2 * gb,
                ..base
            },
            8,
            16 * gb,
        )
        .unwrap();
        assert_eq!(k, Kind::Leech);
        assert_eq!(tier(p), 4);
        // hog + leech: the bigger hunger wins
        let (k, _) = classify(
            &Vitals {
                cpu: 20.0,
                hot_s: 9.0,
                rss: 4 * gb,
                ..base
            },
            8,
            16 * gb,
        )
        .unwrap();
        assert_eq!(k, Kind::Leech);
        assert_eq!(
            classify(&Vitals { io: 20e6, ..base }, 8, 16 * gb)
                .unwrap()
                .0,
            Kind::Miner
        );
        assert_eq!(
            classify(
                &Vitals {
                    state: b'D',
                    d_s: 6.0,
                    ..base
                },
                8,
                16 * gb
            )
            .unwrap()
            .0,
            Kind::Phantom
        );
        // tiers grow with hunger
        assert!(tier(0.01) < tier(0.05) && tier(0.05) < tier(0.1) && tier(0.1) < tier(0.2));
    }

    #[test]
    fn rank_caps() {
        let h = |pid, kind, power| Hostile {
            pid,
            start: 0,
            name: String::new(),
            user: String::new(),
            kind,
            power,
            cpu: 0.0,
            rss: 0,
            rss_rate: 0.0,
            io: 0.0,
            threads: 0,
            age: 0.0,
            remote: String::new(),
            core: 0,
        };
        let mut v: Vec<Hostile> = (0..100).map(|i| h(i, Kind::Zombie, 0.01)).collect();
        v.extend((100..200).map(|i| h(i, Kind::Hog, i as f32 / 1000.0)));
        v.push(h(999, Kind::Intruder, 0.08));
        let r = rank(v);
        assert_eq!(r.len(), CAP_HOSTILES);
        assert_eq!(r[0].pid, 999);
        assert_eq!(r[1].pid, 199);
        assert!(r.iter().filter(|x| x.kind == Kind::Zombie).count() <= CAP_ZOMBIES);
    }

    #[test]
    fn live_sample_smoke() {
        let mut s = Sampler::new();
        let a = s.sample();
        assert!(a.mem_total > 0 && a.nprocs > 0 && !a.cores.is_empty());
        assert!(a.alive(std::process::id()));
    }
}
