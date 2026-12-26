use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Warn,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub key: String,
    pub status: CheckStatus,
    pub current: String,
    pub recommended: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub os: String,
    pub arch: String,
    pub total_ram_mib: u64,
    pub recommended_edge_tier: String,
    pub checks: Vec<DoctorCheck>,
    pub summary_pass: usize,
    pub summary_warn: usize,
}

pub fn run_doctor(as_json: bool) -> anyhow::Result<()> {
    let report = collect_doctor_report();
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("VeloGate Host Kernel & Network Stack Doctor");
    println!(
        "Platform: {}/{} · Total RAM: {} MiB · Recommended Edge Tier: {}",
        report.os, report.arch, report.total_ram_mib, report.recommended_edge_tier
    );
    println!("{}", "-".repeat(78));

    let mut remediations = Vec::new();
    for c in &report.checks {
        let badge = match c.status {
            CheckStatus::Pass => "[PASS]",
            CheckStatus::Warn => "[WARN]",
            CheckStatus::Info => "[INFO]",
        };
        println!(
            "{badge} {:<30} current={:<16} recommended={}",
            c.key, c.current, c.recommended
        );
        println!("       {}", c.detail);
        if let Some(ref rem) = c.remediation {
            remediations.push(rem.clone());
        }
    }

    println!("{}", "-".repeat(78));
    println!(
        "Summary: {} pass, {} warn",
        report.summary_pass, report.summary_warn
    );

    if !remediations.is_empty() {
        println!("\nSuggested /etc/sysctl.d/99-velogate.conf tuning:");
        for r in remediations {
            println!("  {r}");
        }
        println!("Apply with: sudo sysctl --system");
    }

    Ok(())
}

pub fn collect_doctor_report() -> DoctorReport {
    let mut checks = Vec::new();

    // 1. TCP Congestion Control (BBR)
    let cc = read_sysctl("net/ipv4/tcp_congestion_control").unwrap_or_else(|| "unknown".into());
    let cc_ok = cc == "bbr";
    checks.push(DoctorCheck {
        key: "tcp_congestion_control".into(),
        status: if cc_ok { CheckStatus::Pass } else { CheckStatus::Warn },
        current: cc,
        recommended: "bbr".into(),
        detail: "BBR minimizes queue bloat and packet retransmission billing on cross-ocean OUT-billed VPS lines.".into(),
        remediation: (!cc_ok).then(|| "net.ipv4.tcp_congestion_control = bbr".into()),
    });

    // 2. Default qdisc (fq / fq_codel)
    let qdisc = read_sysctl("net/core/default_qdisc").unwrap_or_else(|| "unknown".into());
    let qdisc_ok = qdisc == "fq" || qdisc == "fq_codel";
    checks.push(DoctorCheck {
        key: "default_qdisc".into(),
        status: if qdisc_ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Warn
        },
        current: qdisc,
        recommended: "fq".into(),
        detail: "Fair Queue pacing pairs with BBR to prevent micro-burst drops on SSE and large Delta uploads.".into(),
        remediation: (!qdisc_ok).then(|| "net.core.default_qdisc = fq".into()),
    });

    // 3. TCP Timestamps
    let ts = read_sysctl("net/ipv4/tcp_timestamps").unwrap_or_else(|| "unknown".into());
    let ts_ok = ts == "1";
    checks.push(DoctorCheck {
        key: "tcp_timestamps".into(),
        status: if ts_ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Warn
        },
        current: ts,
        recommended: "1".into(),
        detail: "Required for accurate kernel TCP_INFO RTT sampling and PAWS on high-speed links."
            .into(),
        remediation: (!ts_ok).then(|| "net.ipv4.tcp_timestamps = 1".into()),
    });

    // 4. Socket buffer caps (rmem_max / wmem_max)
    let rmem_max = read_sysctl_u64("net/core/rmem_max").unwrap_or(0);
    let wmem_max = read_sysctl_u64("net/core/wmem_max").unwrap_or(0);
    let min_buf = 16 * 1024 * 1024u64;
    let buf_ok = rmem_max >= min_buf && wmem_max >= min_buf;
    checks.push(DoctorCheck {
        key: "socket_rmem_wmem_max".into(),
        status: if buf_ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Warn
        },
        current: format!("{} / {} KiB", rmem_max / 1024, wmem_max / 1024),
        recommended: ">= 16384 KiB".into(),
        detail: "Large socket buffers sustain full throughput across 150-220ms trans-Pacific BDP links (HTTP/2 & QUIC).".into(),
        remediation: (!buf_ok).then(|| {
            "net.core.rmem_max = 16777216\n  net.core.wmem_max = 16777216\n  net.ipv4.tcp_rmem = 4096 87380 16777216\n  net.ipv4.tcp_wmem = 4096 65536 16777216".into()
        }),
    });

    // 5. File descriptor soft/hard limits (RLIMIT_NOFILE)
    let (nofile_soft, nofile_hard) = read_nofile_limit();
    let nofile_ok = nofile_soft >= 65_535;
    checks.push(DoctorCheck {
        key: "rlimit_nofile".into(),
        status: if nofile_ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Warn
        },
        current: format!("{nofile_soft}/{nofile_hard}"),
        recommended: ">= 65535".into(),
        detail: "Prevents EMFILE under high concurrent SSE connections and spill temporary files."
            .into(),
        remediation: (!nofile_ok)
            .then(|| "Set LimitNOFILE=65535 in systemd unit (velogate-edge@.service)".into()),
    });

    // 6. Memory & Hardware Tier Recommendation
    let total_ram_mib = read_total_ram_mib();
    let recommended_edge_tier = if total_ram_mib < 768 {
        "Tier-S (512M: base_cache_mb=96, max_window_log=22, MemoryMax=384M)".to_string()
    } else if total_ram_mib < 1536 {
        "Tier-M (1G: base_cache_mb=192, max_window_log=22, MemoryMax=512M)".to_string()
    } else {
        "Tier-L (2G+: base_cache_mb=384, max_window_log=23, MemoryMax=1024M)".to_string()
    };
    checks.push(DoctorCheck {
        key: "memory_hardware_tier".into(),
        status: CheckStatus::Info,
        current: format!("{total_ram_mib} MiB"),
        recommended: recommended_edge_tier.clone(),
        detail: "Sizing based on /proc/meminfo with LZ4-compressed Edge BaseCache and mimalloc allocator.".into(),
        remediation: None,
    });

    let summary_pass = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Pass)
        .count();
    let summary_warn = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warn)
        .count();

    DoctorReport {
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        total_ram_mib,
        recommended_edge_tier,
        checks,
        summary_pass,
        summary_warn,
    }
}

fn read_sysctl(rel_path: &str) -> Option<String> {
    let path = format!("/proc/sys/{rel_path}");
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
}

fn read_sysctl_u64(rel_path: &str) -> Option<u64> {
    read_sysctl(rel_path)?.parse::<u64>().ok()
}

#[allow(unsafe_code)]
fn read_nofile_limit() -> (u64, u64) {
    #[cfg(unix)]
    // SAFETY: `libc::rlimit` is a plain C struct safe to zero-initialize; `getrlimit` writes into it.
    unsafe {
        let mut rlim: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim) == 0 {
            return (rlim.rlim_cur as u64, rlim.rlim_max as u64);
        }
    }
    (0, 0)
}

fn read_total_ram_mib() -> u64 {
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            return kb / 1024;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_report_collects_linux_host_checks() {
        let report = collect_doctor_report();
        assert!(report.checks.len() >= 6);
        #[cfg(target_os = "linux")]
        assert!(report.total_ram_mib > 0);
    }
}
