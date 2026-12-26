
use serde::Serialize;
use crate::parser::interfaces::Interface;

#[derive(Debug, Serialize)]
pub struct HealthReport {
    pub total: usize,
    pub up: usize,
    pub down: usize,
    pub no_ip: usize,
    pub health_status: String,
    pub issues: Vec<String>,
    pub interfaces: Vec<Interface>,
}

pub fn analyze_interfaces(interfaces: &[Interface]) -> HealthReport {
    let total = interfaces.len();

    let up = interfaces
        .iter()
        .filter(|i| {
            i.status.eq_ignore_ascii_case("up")
                && i.protocol.eq_ignore_ascii_case("up")
        })
        .count();

    let down = total - up;

    let no_ip = interfaces
        .iter()
        .filter(|i| i.ip_address.eq_ignore_ascii_case("unassigned"))
        .count();

    let mut issues = Vec::new();

    for interface in interfaces {
        if !interface.status.eq_ignore_ascii_case("up")
            || !interface.protocol.eq_ignore_ascii_case("up")
        {
            issues.push(format!(
                "{} is not fully operational (Status: {}, Protocol: {})",
                interface.name,
                interface.status,
                interface.protocol
            ));
        }

        if interface.ip_address.eq_ignore_ascii_case("unassigned") {
            issues.push(format!(
                "{} has no IP address assigned",
                interface.name
            ));
        }
    }

    let health_status = if total == 0 {
        "UNKNOWN"
    } else if down == 0 {
        "HEALTHY"
    } else if up == 0 {
        "CRITICAL"
    } else {
        "WARNING"
    };

    HealthReport {
        total,
        up,
        down,
        no_ip,
        health_status: health_status.to_string(),
        issues,
        interfaces: interfaces.to_vec(),
    }
}

pub fn print_health_report(report: &HealthReport) {
    println!();
    println!("==============================================");
    println!("              NETWORK HEALTH");
    println!("==============================================");

    println!("Health Status   : {}", report.health_status);
    println!("Total           : {}", report.total);
    println!("Interfaces Up   : {}", report.up);
    println!("Interfaces Down : {}", report.down);
    println!("Interfaces No IP: {}", report.no_ip);

    println!("----------------------------------------------");

    if report.issues.is_empty() {
        println!("[+] No interface issues detected.");
    } else {
        println!("[!] Detected Issues:");

        for (index, issue) in report.issues.iter().enumerate() {
            println!("  {}. {}", index + 1, issue);
        }
    }

    println!("==============================================");
}
