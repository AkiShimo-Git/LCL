const MIN_HEAP_MIB: u64 = 512;
const HEAP_STEP_MIB: u64 = 256;

pub fn automatic_memory_mb(modded: bool) -> u32 {
    recommended_heap_mib(physical_memory_mib(), modded)
}

fn recommended_heap_mib(physical_memory: Option<(u64, u64)>, modded: bool) -> u32 {
    let (default, ceiling, divisor) = if modded {
        (3072, 12288, 3)
    } else {
        (2048, 8192, 4)
    };
    let Some((total, available)) = physical_memory.filter(|(total, _)| *total != 0) else {
        return default as u32;
    };

    let available = available.min(total);
    // Leave room for Windows, other applications and the JVM's non-heap memory.
    let reserve = (total / 8).clamp(1024, 4096).max(available.div_ceil(4));
    let budget = available.saturating_sub(reserve);
    let target = (total / divisor).clamp(default, ceiling);
    let heap = target.min(budget) / HEAP_STEP_MIB * HEAP_STEP_MIB;
    heap.max(MIN_HEAP_MIB) as u32
}

#[cfg(windows)]
fn physical_memory_mib() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut memory = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // Windows writes the snapshot to this initialized, correctly sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut memory) } == 0 {
        return None;
    }
    const BYTES_PER_MIB: u64 = 1024 * 1024;
    Some((
        memory.ullTotalPhys / BYTES_PER_MIB,
        memory.ullAvailPhys / BYTES_PER_MIB,
    ))
}

#[cfg(not(windows))]
fn physical_memory_mib() -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modded_instances_get_more_when_memory_is_available() {
        let memory = Some((16384, 12000));
        assert_eq!(recommended_heap_mib(memory, false), 4096);
        assert_eq!(recommended_heap_mib(memory, true), 5376);
    }

    #[test]
    fn respects_current_memory_pressure() {
        let memory = Some((16384, 3840));
        assert_eq!(recommended_heap_mib(memory, false), 1792);
        assert_eq!(recommended_heap_mib(memory, true), 1792);
        assert_eq!(recommended_heap_mib(Some((16384, 0)), true), 512);
    }

    #[test]
    fn caps_heap_size_on_large_systems() {
        let memory = Some((65536, 49152));
        assert_eq!(recommended_heap_mib(memory, false), 8192);
        assert_eq!(recommended_heap_mib(memory, true), 12288);
    }

    #[test]
    fn supplies_defaults_when_the_snapshot_is_unavailable() {
        assert_eq!(recommended_heap_mib(None, false), 2048);
        assert_eq!(recommended_heap_mib(None, true), 3072);
        assert_eq!(recommended_heap_mib(Some((0, 0)), false), 2048);
    }
}
