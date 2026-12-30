#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PerformanceSettings {
    pub automatic: bool,
    pub cpu_budget_percent: i32,
    pub media_parallel: i32,
    pub media_threads: i32,
    pub ai_threads: i32,
    pub reserved_memory_gb: i32,
    pub encoder: String,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            automatic: true,
            cpu_budget_percent: 75,
            media_parallel: 1,
            media_threads: 4,
            ai_threads: 2,
            reserved_memory_gb: 4,
            encoder: "auto".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineResources {
    pub cpu_name: String,
    pub logical_processors: i32,
    pub total_memory_bytes: i64,
    pub available_memory_bytes: i64,
    pub physical_cores: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerformancePlan {
    pub media_parallel: i32,
    pub media_threads: i32,
    pub ai_threads: i32,
    pub network_parallel: i32,
    pub reserved_memory_gb: i32,
    pub encoder: String,
    pub automatic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourcePressure {
    Normal,
    High,
    Critical,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResourceLoad {
    pub cpu_percent: f64,
    pub other_cpu_percent: f64,
    pub available_memory_bytes: i64,
    pub pressure: ResourcePressure,
    pub children_below_normal: bool,
}

pub fn calculate(machine: &MachineResources, settings: &PerformanceSettings) -> PerformancePlan {
    let cpus = machine.logical_processors.max(1);
    let gb = (machine.total_memory_bytes as f64 / 1_073_741_824.0).max(1.0);
    let budget = ((f64::from(cpus) * f64::from(settings.cpu_budget_percent.clamp(25, 90)) / 100.0)
        .floor() as i32)
        .max(1);

    if settings.automatic {
        let parallel = if cpus >= 16 && gb >= 31.0 { 2 } else { 1 };
        // Giữ số nhân vật lý như bản C#: luồng SMT không tăng tốc ggml/ctranslate2.
        let cores = if machine.physical_cores > 0 {
            machine.physical_cores
        } else {
            (cpus / 2).max(1)
        };
        return PerformancePlan {
            media_parallel: parallel,
            media_threads: ((budget - budget / 3) / parallel).clamp(1, 12),
            ai_threads: cores.min(budget).clamp(1, 16),
            network_parallel: if gb < 8.0 { 2 } else { 3 },
            reserved_memory_gb: ((gb * 0.15).ceil() as i32).max(2),
            encoder: "auto".into(),
            automatic: true,
        };
    }

    PerformancePlan {
        media_parallel: settings.media_parallel.clamp(1, cpus.min(4)),
        media_threads: settings.media_threads.clamp(1, cpus),
        ai_threads: settings.ai_threads.clamp(1, cpus),
        network_parallel: 3,
        reserved_memory_gb: settings.reserved_memory_gb.clamp(1, (gb as i32 - 1).max(1)),
        encoder: match settings.encoder.as_str() {
            "auto" | "x264" | "qsv" | "nvenc" => settings.encoder.clone(),
            _ => "auto".into(),
        },
        automatic: false,
    }
}
