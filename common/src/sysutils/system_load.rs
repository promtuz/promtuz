use std::fmt::Debug;

use serde::{Deserialize, Serialize};
use sysinfo::{RefreshKind, System};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct SystemLoad(u8, u8);

impl SystemLoad {
    pub fn cpu(&self) -> u8 {
        self.0
    }
    pub fn ram(&self) -> u8 {
        self.1
    }
}

impl Debug for SystemLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemLoad")
            .field("CPU", &format!("{}%", self.cpu()))
            .field("RAM", &format!("{}%", self.ram()))
            .finish()
    }
}

async fn avg_cpu_usage(sys: &mut System) -> u8 {
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;

    sys.refresh_cpu_all();

    let mut usage = 0f32;
    let mut n = 0u32;

    for cpu in sys.cpus() {
        n += 1;
        usage += (cpu.usage() - usage) / n as f32
    }

    usage.clamp(0.0, 100.0) as u8
}

fn memory_usage(sys: &mut System) -> u8 {
    sys.refresh_memory();

    let (used, total) = if let Some(l) = sys.cgroup_limits() {
        (l.rss, l.total_memory)
    } else {
        (sys.used_memory(), sys.total_memory())
    };

    memory_percent(used, total)
}

fn memory_percent(used: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }

    let percent = u128::from(used) * 100 / u128::from(total);
    percent.min(100) as u8
}

pub async fn system_load() -> SystemLoad {
    let Ok(mut sys) = System::new_with_specifics(RefreshKind::everything().without_processes()) else {
        return SystemLoad(0, 0);
    };

    let cpu = avg_cpu_usage(&mut sys).await;
    let ram = memory_usage(&mut sys);

    SystemLoad(cpu, ram)
}
