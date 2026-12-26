//! # Memory
//!
//! How much memory a build may use, and how much the process holds now. A build that writes to disk sizes its
//! batches and its sort buffer by its budget, and stops with an error at the first checkpoint that finds the process
//! over it, so a container's limit ends a build cleanly instead of the kernel killing the process.
//!
//! The limit is read where the process runs: its cgroup's (`memory.max` in cgroup v2, `memory.limit_in_bytes` in
//! v1), else the machine's memory. The memory held is what the process cannot give back ([`Held`]): on Linux its
//! anonymous and shared pages, less those it freed lazily; on macOS its physical footprint. The resident set counts
//! more: the pages of files, and pages already freed that the system has not yet taken back. The kernel takes both
//! back before it kills a process, so neither is held against a budget.

use serde::Serialize;

/// Where a memory limit was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LimitSource {
    /// The cgroup v2 `memory.max` of this process's cgroup or the lowest of its parents.
    Cgroup2,
    /// The cgroup v1 `memory.limit_in_bytes` of this process's memory cgroup.
    Cgroup1,
    /// The machine's memory.
    Physical,
}

/// A memory limit, in bytes, and where it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Limit {
    pub bytes: u64,
    pub source: LimitSource,
}

/// The memory a build may let the process hold, in bytes, and the limit it was taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Budget {
    /// `None`: no limit was given or found, so nothing is refused.
    pub bytes: Option<u64>,
    /// The limit found where the process runs, given or not.
    pub limit: Option<Limit>,
    /// The budget was given by the caller.
    pub given: bool,
    /// The process's high-water mark when the budget was made ([`Held::high_water`]): a mark no higher than this was
    /// set before the build.
    #[serde(skip)]
    pub(crate) high_water_at_start: Option<u64>,
}

/// The share of a limit a build takes when no budget is given; the rest is room for what the process holds besides
/// the build (its own inputs, the caller's work) and for what one batch adds between checkpoints.
const SHARE_PERCENT: u64 = 85;

const MIB: u64 = 1024 * 1024;

impl Budget {
    /// `given_mb` MiB when given; else 85% of the limit this process runs under.
    pub fn new(given_mb: Option<u64>) -> Budget {
        let limit = limit();
        let high_water_at_start = held().and_then(|h| h.high_water());
        match given_mb {
            Some(mb) => Budget { bytes: Some(mb.saturating_mul(MIB)), limit, given: true, high_water_at_start },
            None => Budget { bytes: limit.map(|l| l.bytes / 100 * SHARE_PERCENT), limit, given: false, high_water_at_start },
        }
    }

    /// The bytes the sort of a build's records may hold at once: a quarter of the budget, between 4 MiB and 512 MiB
    /// (64 MiB with no budget).
    pub(crate) fn sort_buffer(&self) -> usize {
        self.bytes.map_or(64 * MIB, |b| (b / 4).clamp(4 * MIB, 512 * MIB)) as usize
    }

    /// The source bytes one batch of files may hold: a 256th of the budget, between 64 KiB and 8 MiB (8 MiB with no
    /// budget). A batch's work holds about 30 times its source at its peak (measured on vLLM), so a batch takes about
    /// an eighth of the budget. A file larger than a batch is a batch of its own.
    pub(crate) fn batch_bytes(&self) -> usize {
        self.bytes.map_or(8 * MIB, |b| (b / 256).clamp(64 * 1024, 8 * MIB)) as usize
    }

    /// How many functions one batch of growth estimates writes at once: a sixteenth of the budget at 16 KiB a
    /// function, at least 64 (4,096 with no budget).
    pub(crate) fn functions_per_batch(&self) -> usize {
        self.bytes.map_or(4096, |b| (b / 16 / 16384).max(64)) as usize
    }

    /// `wanted` bytes, or fewer: half the room the budget has left now, and at least 4 MiB. `wanted` with no budget,
    /// or where the memory held cannot be read. What a step that starts late sizes itself by, the process holding
    /// what the steps before it freed but kept.
    pub(crate) fn room_for(&self, wanted: usize) -> usize {
        let (Some(budget), Some(held)) = (self.bytes, held()) else { return wanted };
        wanted.min((budget.saturating_sub(held.bytes()) / 2).max(4 * MIB) as usize)
    }

    /// An error when the process holds more than the budget after `step`, or held more at some moment since the
    /// budget was made; `Ok` with no budget, or where the memory held cannot be read.
    pub(crate) fn check(&self, step: &str) -> anyhow::Result<()> {
        if self.bytes.is_none() {
            return Ok(());
        }
        let Some(held) = held() else { return Ok(()) };
        self.judge(step, &held)
    }

    /// [`Budget::check`] on `held`. The checks run between steps and what is held falls when a step frees what it
    /// built, so a step's own peak is seen only through the high-water mark.
    fn judge(&self, step: &str, held: &Held) -> anyhow::Result<()> {
        let Some(budget) = self.bytes else { return Ok(()) };
        let peak = self.peak_since_start(held);
        let since = peak.map(|p| format!(", at most {} MiB since the build began", p / MIB)).unwrap_or_default();
        crate::journal::line(&format!("memory after {step}: {} MiB of {} MiB{since} ({})", held.bytes() / MIB, budget / MIB, held.parts()));
        if held.bytes().max(peak.unwrap_or(0)) <= budget {
            return Ok(());
        }
        anyhow::bail!("{}", over_budget(step, held, peak, self));
    }

    /// The most the process held since the budget was made, when its high-water mark has risen since then; `None`
    /// when it has not (the mark was set before the build), or where the system keeps none.
    fn peak_since_start(&self, held: &Held) -> Option<u64> {
        let mark = held.high_water()?;
        if mark > self.high_water_at_start.unwrap_or(0) {
            held.peak()
        } else {
            None
        }
    }
}

/// What the process holds now, as the system counts it, with the parts it was counted from. [`Held::bytes`] is what
/// a budget is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Linux (`/proc/self/status`, `/proc/self/smaps_rollup`): the anonymous pages (`RssAnon`) and the shared-memory
    /// pages (`RssShmem`) held, less the anonymous pages freed lazily (`LazyFree`, freed with `MADV_FREE` and not yet
    /// taken back). The pages of files (`RssFile`) are not held: the kernel can drop them.
    /// `high_water` is the resident set's high-water mark (`VmHWM`).
    Linux { anon: u64, file: u64, shmem: u64, lazy_free: u64, high_water: u64 },
    /// macOS: the physical footprint (`ri_phys_footprint`). The resident set beside it keeps pages already freed.
    /// `high_water` is the footprint's high-water mark (`ri_lifetime_max_phys_footprint`).
    Footprint { footprint: u64, resident: u64, high_water: u64 },
    /// Only the resident set could be read (a Linux before 4.5, which has no `RssAnon`).
    Resident { resident: u64 },
}

impl Held {
    /// The bytes held.
    pub fn bytes(&self) -> u64 {
        match *self {
            Held::Linux { anon, shmem, lazy_free, .. } => (anon + shmem).saturating_sub(lazy_free),
            Held::Footprint { footprint, .. } => footprint,
            Held::Resident { resident } => resident,
        }
    }

    /// The high-water mark the system keeps for the process, since it started; `None` where it keeps none here.
    pub fn high_water(&self) -> Option<u64> {
        match *self {
            Held::Linux { high_water, .. } | Held::Footprint { high_water, .. } => Some(high_water),
            Held::Resident { .. } => None,
        }
    }

    /// The most held at the high-water mark. On macOS the mark itself. On Linux the resident mark less the pages of
    /// files and those freed lazily now: their share at the mark is not kept, so this is an estimate.
    pub fn peak(&self) -> Option<u64> {
        match *self {
            Held::Linux { file, lazy_free, high_water, .. } => Some(high_water.saturating_sub(file + lazy_free)),
            Held::Footprint { high_water, .. } => Some(high_water),
            Held::Resident { .. } => None,
        }
    }

    /// How the bytes were counted, in MiB, as the journal and an error give it.
    pub fn parts(&self) -> String {
        match *self {
            Held::Linux { anon, file, shmem, lazy_free, .. } => format!(
                "RssAnon {} MiB + RssShmem {} MiB - LazyFree {} MiB; RssFile {} MiB not counted",
                anon / MIB,
                shmem / MIB,
                lazy_free / MIB,
                file / MIB
            ),
            Held::Footprint { resident, .. } => format!("the physical footprint; resident {} MiB", resident / MIB),
            Held::Resident { .. } => "the resident set".to_string(),
        }
    }
}

/// What a build that stops for memory says: where, how much it holds, the most it held since it began, how that was
/// counted, the budget and the limit it came from.
fn over_budget(step: &str, held: &Held, peak: Option<u64>, budget: &Budget) -> String {
    let mib = |b: u64| b / MIB;
    let whence = match (budget.given, budget.limit) {
        (true, _) => "given".to_string(),
        (false, Some(l)) => format!("{}% of the {} limit, {} MiB", SHARE_PERCENT, source_name(l.source), mib(l.bytes)),
        (false, None) => "no limit".to_string(),
    };
    format!(
        "memory budget exceeded after {step}: the process holds {} MiB{} ({}), the budget is {} MiB ({whence}); the build stopped and wrote no graph",
        mib(held.bytes()),
        peak.map(|p| format!(" and held {} MiB since the build began", mib(p))).unwrap_or_default(),
        held.parts(),
        mib(budget.bytes.unwrap_or(0))
    )
}

fn source_name(s: LimitSource) -> &'static str {
    match s {
        LimitSource::Cgroup2 => "cgroup v2",
        LimitSource::Cgroup1 => "cgroup v1",
        LimitSource::Physical => "machine's",
    }
}

/// The memory limit this process runs under: its cgroup's when it has one, the machine's otherwise; the lower of the
/// two when both are known. `None` where neither can be read.
pub fn limit() -> Option<Limit> {
    lower(cgroup_limit(), physical_bytes().map(|bytes| Limit { bytes, source: LimitSource::Physical }))
}

/// The lower of a cgroup's limit and the machine's, the cgroup's when they are equal.
fn lower(cgroup: Option<Limit>, physical: Option<Limit>) -> Option<Limit> {
    match (cgroup, physical) {
        (Some(c), Some(p)) => Some(if c.bytes <= p.bytes { c } else { p }),
        (c, p) => c.or(p),
    }
}

/// What this process holds now. `None` where the system does not say.
pub fn held() -> Option<Held> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok();
        let rollup = std::fs::read_to_string("/proc/self/smaps_rollup").ok();
        return linux_held(status.as_deref(), rollup.as_deref()).or_else(|| resident_bytes().map(|resident| Held::Resident { resident }));
    }
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        let got = unsafe { libc::proc_pid_rusage(std::process::id() as libc::c_int, libc::RUSAGE_INFO_V4, (&mut info as *mut libc::rusage_info_v4).cast()) };
        return (got == 0).then_some(Held::Footprint {
            footprint: info.ri_phys_footprint,
            resident: info.ri_resident_size,
            high_water: info.ri_lifetime_max_phys_footprint,
        });
    }
    #[allow(unreachable_code)]
    None
}

/// What a Linux process holds, from its `/proc/self/status` and `/proc/self/smaps_rollup`; `None` where the status
/// has no `RssAnon`. With no rollup (a Linux before 4.14) nothing is counted as freed lazily.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linux_held(status: Option<&str>, rollup: Option<&str>) -> Option<Held> {
    let status = status?;
    let anon = kib_field(status, "RssAnon:")?;
    Some(Held::Linux {
        anon,
        file: kib_field(status, "RssFile:").unwrap_or(0),
        shmem: kib_field(status, "RssShmem:").unwrap_or(0),
        lazy_free: rollup.and_then(|r| kib_field(r, "LazyFree:")).unwrap_or(0),
        high_water: kib_field(status, "VmHWM:").unwrap_or(0),
    })
}

/// The resident set of this process now, in bytes: more than it holds ([`held`]). `None` where the system does not
/// say.
pub fn resident_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        return statm_resident(&statm, u64::try_from(page).ok()?);
    }
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        let got = unsafe {
            libc::proc_pidinfo(std::process::id() as libc::c_int, libc::PROC_PIDTASKINFO, 0, (&mut info as *mut libc::proc_taskinfo).cast(), size)
        };
        return (got == size).then_some(info.pti_resident_size);
    }
    #[allow(unreachable_code)]
    None
}

/// The machine's memory, in bytes.
fn physical_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        return kib_field(&std::fs::read_to_string("/proc/meminfo").ok()?, "MemTotal:");
    }
    #[cfg(target_os = "macos")]
    {
        let mut bytes: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let got = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&mut bytes as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0) };
        return (got == 0 && bytes > 0).then_some(bytes);
    }
    #[allow(unreachable_code)]
    None
}

/// The limit of this process's cgroup, from the files under `/sys/fs/cgroup`.
fn cgroup_limit() -> Option<Limit> {
    #[cfg(target_os = "linux")]
    {
        let membership = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        let read = |p: &str| std::fs::read_to_string(p).ok();
        return cgroup_limit_from(&membership, read);
    }
    #[allow(unreachable_code)]
    None
}

/// The limit a process in the cgroups `membership` names (`/proc/self/cgroup`) has, reading each control file
/// through `read`. In v2 the lowest `memory.max` from its own cgroup up to the root is the limit; in v1 its memory
/// cgroup's `memory.limit_in_bytes`, or the root's.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_limit_from(membership: &str, read: impl Fn(&str) -> Option<String>) -> Option<Limit> {
    for line in membership.lines() {
        if let Some(path) = line.strip_prefix("0::") {
            let mut lowest: Option<u64> = None;
            let mut dir = path.trim_end_matches('/').to_string();
            loop {
                if let Some(v) = read(&format!("/sys/fs/cgroup{dir}/memory.max")).as_deref().and_then(cgroup2_max) {
                    lowest = Some(lowest.map_or(v, |l| l.min(v)));
                }
                match dir.rfind('/') {
                    Some(i) => dir.truncate(i),
                    None => break,
                }
            }
            if let Some(bytes) = lowest {
                return Some(Limit { bytes, source: LimitSource::Cgroup2 });
            }
        }
    }
    for line in membership.lines() {
        let mut parts = line.splitn(3, ':');
        let (_, controllers, path) = (parts.next(), parts.next()?, parts.next()?);
        if !controllers.split(',').any(|c| c == "memory") {
            continue;
        }
        let own = format!("/sys/fs/cgroup/memory{}/memory.limit_in_bytes", path.trim_end_matches('/'));
        let bytes = read(&own).or_else(|| read("/sys/fs/cgroup/memory/memory.limit_in_bytes")).as_deref().and_then(cgroup1_limit)?;
        return Some(Limit { bytes, source: LimitSource::Cgroup1 });
    }
    None
}

/// A cgroup v2 `memory.max`: bytes, or `max` for none.
fn cgroup2_max(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// A cgroup v1 `memory.limit_in_bytes`: bytes, where no limit reads as a number near 2⁶³.
fn cgroup1_limit(text: &str) -> Option<u64> {
    text.trim().parse::<u64>().ok().filter(|&b| b < 1 << 60)
}

/// The field `name` (with its colon) of a `/proc` file that gives sizes in kB (`/proc/meminfo`,
/// `/proc/self/status`, `/proc/self/smaps_rollup`), in bytes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn kib_field(text: &str, name: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with(name))?;
    let kib: u64 = line[name.len()..].trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kib * 1024)
}

/// The resident set in `/proc/self/statm` (its second field, in pages), in bytes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn statm_resident(text: &str, page: u64) -> Option<u64> {
    let pages: u64 = text.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn files(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |p: &str| map.get(p).cloned()
    }

    #[test]
    fn cgroup_v2_takes_the_lowest_limit_from_its_own_cgroup_up() {
        let read = files(&[
            ("/sys/fs/cgroup/app/job/memory.max", "max\n"),
            ("/sys/fs/cgroup/app/memory.max", "536870912\n"),
            ("/sys/fs/cgroup/memory.max", "1073741824\n"),
        ]);
        assert_eq!(cgroup_limit_from("0::/app/job\n", &read), Some(Limit { bytes: 536870912, source: LimitSource::Cgroup2 }));
        // A container's own namespace: its cgroup is the root.
        let read = files(&[("/sys/fs/cgroup/memory.max", "268435456\n")]);
        assert_eq!(cgroup_limit_from("0::/\n", &read), Some(Limit { bytes: 268435456, source: LimitSource::Cgroup2 }));
        let read = files(&[("/sys/fs/cgroup/memory.max", "max\n")]);
        assert_eq!(cgroup_limit_from("0::/\n", &read), None, "max is no limit");
    }

    #[test]
    fn cgroup_v1_reads_the_memory_controller_and_no_limit_is_none() {
        let membership = "12:cpu,cpuacct:/docker/x\n4:memory:/docker/x\n";
        let read = files(&[("/sys/fs/cgroup/memory/docker/x/memory.limit_in_bytes", "1610612736\n")]);
        assert_eq!(cgroup_limit_from(membership, &read), Some(Limit { bytes: 1610612736, source: LimitSource::Cgroup1 }));
        let read = files(&[("/sys/fs/cgroup/memory/memory.limit_in_bytes", "9223372036854771712\n")]);
        assert_eq!(cgroup_limit_from(membership, &read), None, "the v1 way of saying none");
        let read = files(&[("/sys/fs/cgroup/memory/memory.limit_in_bytes", "1048576\n")]);
        assert_eq!(cgroup_limit_from("4:memory:/\n", &read), Some(Limit { bytes: 1048576, source: LimitSource::Cgroup1 }));
        assert_eq!(cgroup_limit_from("3:cpu:/x\n", &read), None, "no memory controller");
    }

    #[test]
    fn meminfo_and_statm_are_read_in_bytes() {
        assert_eq!(kib_field("MemFree: 10 kB\nMemTotal:       16384 kB\n", "MemTotal:"), Some(16384 * 1024));
        assert_eq!(kib_field("MemFree: 10 kB\n", "MemTotal:"), None);
        assert_eq!(kib_field("MemTotal: many kB\n", "MemTotal:"), None);
        assert_eq!(statm_resident("2000 300 40 5 0 60 0\n", 4096), Some(300 * 4096));
        assert_eq!(statm_resident("2000\n", 4096), None);
    }

    #[test]
    fn this_machine_has_a_limit_and_a_resident_set() {
        let l = limit().expect("macOS and Linux both say");
        assert!(l.bytes > 64 * MIB, "{l:?}");
        let resident = resident_bytes().expect("macOS and Linux both say");
        assert!(resident > MIB && resident < l.bytes, "{resident}");
        let held = held().expect("macOS and Linux both say");
        assert!(held.bytes() > MIB && held.bytes() < l.bytes, "{held:?}");
        assert!(!matches!(held, Held::Resident { .. }), "a current system says more than the resident set: {held:?}");
    }

    /// Linux: anonymous and shared pages are held, less those freed lazily; files' pages are not. Without a rollup
    /// nothing is freed lazily; without `RssAnon` nothing is read here, and the resident set is taken instead.
    #[test]
    fn linux_holds_anonymous_and_shared_pages_less_those_freed_lazily() {
        let status = "Name:\tontosys\nVmHWM:\t  900000 kB\nVmRSS:\t  600000 kB\nRssAnon:\t  400000 kB\nRssFile:\t  150000 kB\nRssShmem:\t   50000 kB\n";
        let rollup = "55d0-7ffe ---p 00000000 00:00 0 [rollup]\nRss:   600000 kB\nAnonymous:   400000 kB\nLazyFree:   120000 kB\n";
        let held = linux_held(Some(status), Some(rollup)).unwrap();
        assert_eq!(held, Held::Linux { anon: 400000 * 1024, file: 150000 * 1024, shmem: 50000 * 1024, lazy_free: 120000 * 1024, high_water: 900000 * 1024 });
        assert_eq!(held.peak(), Some((900000 - 150000 - 120000) * 1024));
        assert_eq!(held.bytes(), (400000 + 50000 - 120000) * 1024);
        assert_eq!(held.parts(), "RssAnon 390 MiB + RssShmem 48 MiB - LazyFree 117 MiB; RssFile 146 MiB not counted");
        assert_eq!(linux_held(Some(status), None).unwrap().bytes(), (400000 + 50000) * 1024);
        assert_eq!(linux_held(Some("RssAnon: 10 kB\n"), Some("LazyFree: 99 kB\n")).unwrap().bytes(), 0, "never below nothing");
        assert_eq!(linux_held(Some("VmRSS: 600000 kB\n"), Some(rollup)), None);
        assert_eq!(linux_held(None, Some(rollup)), None);
    }

    #[test]
    fn each_count_names_its_parts() {
        let mac = Held::Footprint { footprint: 449 * MIB, resident: 753 * MIB, high_water: 449 * MIB };
        assert_eq!((mac.bytes(), mac.parts().as_str()), (449 * MIB, "the physical footprint; resident 753 MiB"));
        let old = Held::Resident { resident: 600 * MIB };
        assert_eq!((old.bytes(), old.parts().as_str()), (600 * MIB, "the resident set"));
    }

    #[test]
    fn a_budget_given_is_taken_and_one_found_is_a_share_of_the_limit() {
        let given = Budget::new(Some(512));
        assert_eq!((given.bytes, given.given), (Some(512 * MIB), true));
        let found = Budget::new(None);
        let l = found.limit.unwrap();
        assert_eq!((found.bytes, found.given), (Some(l.bytes / 100 * SHARE_PERCENT), false));
    }

    #[test]
    fn sizes_follow_the_budget_within_their_bounds() {
        let b = |mb: u64| Budget { bytes: Some(mb * MIB), limit: None, given: true, high_water_at_start: None };
        let none = Budget { bytes: None, limit: None, given: false, high_water_at_start: None };
        assert_eq!((b(435).sort_buffer(), b(1).sort_buffer(), b(8192).sort_buffer(), none.sort_buffer()), ((435 * MIB / 4) as usize, (4 * MIB) as usize, (512 * MIB) as usize, (64 * MIB) as usize));
        assert_eq!((b(435).batch_bytes(), b(1).batch_bytes(), b(8192).batch_bytes(), none.batch_bytes()), ((435 * MIB / 256) as usize, 64 * 1024, (8 * MIB) as usize, (8 * MIB) as usize));
        assert_eq!((b(435).functions_per_batch(), b(1).functions_per_batch(), none.functions_per_batch()), ((435 * MIB / 16 / 16384) as usize, 64, 4096));
    }

    /// A cgroup's limit is taken when it is below the machine's memory, the machine's when the cgroup allows more.
    #[test]
    fn the_lower_limit_is_the_one_a_process_runs_under() {
        let at = |bytes, source| Some(Limit { bytes, source });
        assert_eq!(lower(at(512 * MIB, LimitSource::Cgroup2), at(8192 * MIB, LimitSource::Physical)), at(512 * MIB, LimitSource::Cgroup2));
        assert_eq!(lower(at(16384 * MIB, LimitSource::Cgroup1), at(8192 * MIB, LimitSource::Physical)), at(8192 * MIB, LimitSource::Physical));
        assert_eq!(lower(None, at(8192 * MIB, LimitSource::Physical)), at(8192 * MIB, LimitSource::Physical));
        assert_eq!(lower(at(1, LimitSource::Cgroup2), None), at(1, LimitSource::Cgroup2));
        assert_eq!(lower(None, None), None);
    }

    /// A late step takes what it wants while the budget has room, half the room when it has less, and never less
    /// than 4 MiB.
    #[test]
    fn a_late_step_takes_half_the_room_left() {
        let wanted = 64 * MIB as usize;
        let room = |bytes: Option<u64>| Budget { bytes, limit: None, given: true, high_water_at_start: None }.room_for(wanted);
        assert_eq!((room(Some(u64::MAX)), room(Some(1)), room(None)), (wanted, 4 * MIB as usize, wanted));
        let held = held().unwrap().bytes();
        assert_eq!(room(Some(held + 2 * wanted as u64 + 64 * MIB)), wanted);
    }

    #[test]
    fn over_the_budget_the_build_stops_and_says_why() {
        let tiny = Budget { bytes: Some(1), limit: Some(Limit { bytes: 512 * MIB, source: LimitSource::Cgroup2 }), given: false, high_water_at_start: None };
        let err = tiny.check("parsing 3 files").unwrap_err().to_string();
        assert!(err.starts_with("memory budget exceeded after parsing 3 files: the process holds "), "{err}");
        assert!(err.contains(" since the build began (the physical footprint; resident ") || err.contains(" since the build began (RssAnon "), "{err}");
        assert!(err.contains("the budget is 0 MiB (85% of the cgroup v2 limit, 512 MiB)"), "{err}");
        let given = Budget { bytes: Some(1), limit: None, given: true, high_water_at_start: None };
        assert!(given.check("x").unwrap_err().to_string().contains("(given)"));
        let held = Held::Linux { anon: 3 * MIB, file: 5 * MIB, shmem: 0, lazy_free: 0, high_water: 8 * MIB };
        let at = |bytes, limit| Budget { bytes, limit, given: false, high_water_at_start: None };
        assert!(over_budget("x", &held, None, &at(None, None)).contains("(no limit)"));
        assert!(over_budget("x", &held, None, &at(Some(MIB), Some(Limit { bytes: 2 * MIB, source: LimitSource::Cgroup1 }))).contains("cgroup v1 limit, 2 MiB"));
        assert_eq!(
            over_budget("x", &held, None, &at(Some(MIB), Some(Limit { bytes: 2 * MIB, source: LimitSource::Physical }))),
            "memory budget exceeded after x: the process holds 3 MiB (RssAnon 3 MiB + RssShmem 0 MiB - LazyFree 0 MiB; RssFile 5 MiB not counted), the budget is 1 MiB (85% of the machine's limit, 2 MiB); the build stopped and wrote no graph"
        );
        Budget { bytes: Some(u64::MAX), limit: None, given: true, high_water_at_start: None }.check("x").unwrap();
        Budget { bytes: None, limit: None, given: false, high_water_at_start: None }.check("x").unwrap();
    }

    /// A step that built more than the budget and freed it before the check is refused through the high-water mark,
    /// once that mark has risen since the budget was made; a mark the caller set before the build is not the build's.
    #[test]
    fn a_peak_between_two_checks_is_refused() {
        let budget = |start: Option<u64>| Budget { bytes: Some(500 * MIB), limit: None, given: true, high_water_at_start: start };
        let mac = |high_water| Held::Footprint { footprint: 100 * MIB, resident: 900 * MIB, high_water };
        assert_eq!(budget(Some(400 * MIB)).peak_since_start(&mac(450 * MIB)), Some(450 * MIB));
        budget(Some(400 * MIB)).judge("x", &mac(450 * MIB)).unwrap();
        let err = budget(Some(400 * MIB)).judge("the member links", &mac(1075 * MIB)).unwrap_err().to_string();
        assert!(err.starts_with("memory budget exceeded after the member links: the process holds 100 MiB and held 1075 MiB since the build began (the physical footprint; resident 900 MiB), the budget is 500 MiB (given)"), "{err}");
        // The caller's mark, set before the build: the build is judged by what it holds now.
        assert_eq!(budget(Some(2000 * MIB)).peak_since_start(&mac(2000 * MIB)), None);
        budget(Some(2000 * MIB)).judge("x", &mac(2000 * MIB)).unwrap();
        assert_eq!(budget(None).peak_since_start(&mac(450 * MIB)), Some(450 * MIB), "no mark at the start: every mark is the build's");
        // Linux: the resident mark less files' pages and those freed lazily now.
        let linux = Held::Linux { anon: 300 * MIB, file: 50 * MIB, shmem: 0, lazy_free: 20 * MIB, high_water: 800 * MIB };
        assert_eq!(budget(Some(700 * MIB)).peak_since_start(&linux), Some(730 * MIB));
        assert!(budget(Some(700 * MIB)).judge("x", &linux).is_err());
        let old = Held::Resident { resident: 300 * MIB };
        assert_eq!((old.high_water(), old.peak(), budget(None).peak_since_start(&old)), (None, None, None));
        budget(None).judge("x", &old).unwrap();
        Budget { bytes: None, limit: None, given: false, high_water_at_start: None }.judge("x", &old).unwrap();
    }
}
