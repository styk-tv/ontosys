//! # Memory
//!
//! How much memory a build may use, and how much the process holds now. A build that writes to disk sizes its
//! batches and its sort buffer by its budget, and stops with an error at the first checkpoint that finds the process
//! over it, so a container's limit ends a build cleanly instead of the kernel killing the process.
//!
//! The limit is read where the process runs: its cgroup's (`memory.max` in cgroup v2, `memory.limit_in_bytes` in
//! v1), else the machine's memory. The memory held is the resident set, the whole process's: what the kernel counts
//! against a container's limit.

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
}

/// The share of a limit a build takes when no budget is given; the rest is room for what the process holds besides
/// the build (its own inputs, the caller's work) and for what one batch adds between checkpoints.
const SHARE_PERCENT: u64 = 85;

const MIB: u64 = 1024 * 1024;

impl Budget {
    /// `given_mb` MiB when given; else 85% of the limit this process runs under.
    pub fn new(given_mb: Option<u64>) -> Budget {
        let limit = limit();
        match given_mb {
            Some(mb) => Budget { bytes: Some(mb.saturating_mul(MIB)), limit, given: true },
            None => Budget { bytes: limit.map(|l| l.bytes / 100 * SHARE_PERCENT), limit, given: false },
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
        let (Some(budget), Some(held)) = (self.bytes, resident_bytes()) else { return wanted };
        wanted.min((budget.saturating_sub(held) / 2).max(4 * MIB) as usize)
    }

    /// An error when the process holds more than the budget after `step`; `Ok` with no budget, or where the memory
    /// held cannot be read.
    pub(crate) fn check(&self, step: &str) -> anyhow::Result<()> {
        let (Some(budget), Some(held)) = (self.bytes, resident_bytes()) else { return Ok(()) };
        crate::journal::line(&format!("memory after {step}: {} MiB of {} MiB", held / MIB, budget / MIB));
        if held <= budget {
            return Ok(());
        }
        anyhow::bail!("{}", over_budget(step, held, self));
    }
}

/// What a build that stops for memory says: where, how much it held, the budget and the limit it came from.
fn over_budget(step: &str, held: u64, budget: &Budget) -> String {
    let mib = |b: u64| b / MIB;
    let whence = match (budget.given, budget.limit) {
        (true, _) => "given".to_string(),
        (false, Some(l)) => format!("{}% of the {} limit, {} MiB", SHARE_PERCENT, source_name(l.source), mib(l.bytes)),
        (false, None) => "no limit".to_string(),
    };
    format!(
        "memory budget exceeded after {step}: the process holds {} MiB, the budget is {} MiB ({whence}); the build stopped and wrote no graph",
        mib(held),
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

/// The resident set of this process now, in bytes. `None` where the system does not say.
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
        return meminfo_total(&std::fs::read_to_string("/proc/meminfo").ok()?);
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

/// `MemTotal` in `/proc/meminfo`, in bytes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn meminfo_total(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kib: u64 = line.trim_start_matches("MemTotal:").trim().trim_end_matches("kB").trim().parse().ok()?;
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
        assert_eq!(meminfo_total("MemFree: 10 kB\nMemTotal:       16384 kB\n"), Some(16384 * 1024));
        assert_eq!(meminfo_total("MemFree: 10 kB\n"), None);
        assert_eq!(statm_resident("2000 300 40 5 0 60 0\n", 4096), Some(300 * 4096));
        assert_eq!(statm_resident("2000\n", 4096), None);
    }

    #[test]
    fn this_machine_has_a_limit_and_a_resident_set() {
        let l = limit().expect("macOS and Linux both say");
        assert!(l.bytes > 64 * MIB, "{l:?}");
        let held = resident_bytes().expect("macOS and Linux both say");
        assert!(held > MIB && held < l.bytes, "{held}");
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
        let b = |mb: u64| Budget { bytes: Some(mb * MIB), limit: None, given: true };
        let none = Budget { bytes: None, limit: None, given: false };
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
        let room = |bytes: Option<u64>| Budget { bytes, limit: None, given: true }.room_for(wanted);
        assert_eq!((room(Some(u64::MAX)), room(Some(1)), room(None)), (wanted, 4 * MIB as usize, wanted));
        let held = resident_bytes().unwrap();
        assert_eq!(room(Some(held + 2 * wanted as u64 + 64 * MIB)), wanted);
    }

    #[test]
    fn over_the_budget_the_build_stops_and_says_why() {
        let tiny = Budget { bytes: Some(1), limit: Some(Limit { bytes: 512 * MIB, source: LimitSource::Cgroup2 }), given: false };
        let err = tiny.check("parsing 3 files").unwrap_err().to_string();
        assert!(err.starts_with("memory budget exceeded after parsing 3 files: the process holds "), "{err}");
        assert!(err.contains("the budget is 0 MiB (85% of the cgroup v2 limit, 512 MiB)"), "{err}");
        let given = Budget { bytes: Some(1), limit: None, given: true };
        assert!(given.check("x").unwrap_err().to_string().contains("(given)"));
        assert!(over_budget("x", 3 * MIB, &Budget { bytes: None, limit: None, given: false }).contains("(no limit)"));
        assert!(over_budget("x", 3 * MIB, &Budget { bytes: Some(MIB), limit: Some(Limit { bytes: 2 * MIB, source: LimitSource::Cgroup1 }), given: false }).contains("cgroup v1 limit, 2 MiB"));
        assert!(over_budget("x", 3 * MIB, &Budget { bytes: Some(MIB), limit: Some(Limit { bytes: 2 * MIB, source: LimitSource::Physical }), given: false }).contains("machine's limit"));
        Budget { bytes: Some(u64::MAX), limit: None, given: true }.check("x").unwrap();
        Budget { bytes: None, limit: None, given: false }.check("x").unwrap();
    }
}
