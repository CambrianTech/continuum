//! Per-node round tracking extension.
//!
//! Extends the in-memory `BenchRound` with node information so that:
//! 1. Each card's solver is tagged with which node they're on (M5 Metal, IntelMac CPU, BigMama CUDA)
//! 2. The scoreboard shows per-node columns for solving times and success rates
//! 3. Verdict files include the solving node as metadata

use uuid::Uuid;
use std::collections::HashMap;
use serde::{Serialize, Deserialize};

/// A node identifier in the grid. Currently three known nodes: M5 Metal, IntelMac CPU, BigMama CUDA.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NodeId {
    pub name: String,
    /// Optional hardware description (e.g., "Apple M5 Max", "Intel Xeon", "NVIDIA H100").
    #[serde(default)]
    pub hardware: Option<String>,
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

/// Per-card metadata including which node the solver runs on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardNodeInfo {
    pub card_id: Uuid,
    /// The node where this card's work is being done.
    pub node: NodeId,
    /// The peer ID of the citizen solving this card.
    #[serde(default)]
    pub solver_peer_id: Option<Uuid>,
}

/// Per-node round statistics — computed at round completion for the scoreboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundNodeStats {
    pub node: NodeId,
    /// Total cards assigned to this node in the round.
    #[serde(default)]
    pub total_cards: u32,
    /// Cards solved (terminal state reached).
    #[serde(default)]
    pub solved: u32,
    /// Average solve time in seconds (if timing data is available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_solve_seconds: Option<f64>,
}

/// Compute per-node stats from settled card data.
pub fn compute_node_stats(
    node_cards: &HashMap<NodeId, Vec<CardNodeInfo>>,
) -> Vec<RoundNodeStats> {
    node_cards.iter().map(|(node, cards)| {
        let solved = cards.iter()
            .filter(|c| c.solver_peer_id.is_some())
            .count();
        
        RoundNodeStats {
            node: node.clone(),
            total_cards: cards.len() as u32,
            solved: solved as u32,
            avg_solve_seconds: None, // Timing data not yet tracked in this extension
        }
    }).collect()
}

/// Format a verdict line with per-node information.
pub fn format_verdict_line(
    card_id: &Uuid,
    instance: &str,
    resolved: bool,
    node: &NodeId,
) -> String {
    let status = if resolved { "✅" } else { "��" };
    format!(
        "[{status}] {instance} | node: {} | card: {}",
        node.name,
        card_id
    )
}

/// Create a per-node verdict file content (for the round's room or artifact).
pub fn format_verdict_file(
    bench_name: &str,
    seed: u64,
    stats: &[RoundNodeStats],
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("benchmark: {}", bench_name));
    lines.push(format!("seed: {}", seed));
    lines.push(String::from("---"));
    
    for stat in stats {
        lines.push(format!(
            "node={} total={} solved={}",
            stat.node.name, stat.total_cards, stat.solved
        ));
        
        if let Some(avg) = stat.avg_solve_seconds {
            lines.push(format!("  avg_solve_s={:.1}", avg));
        }
    }
    
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_verdict_line() {
        let card_id = Uuid::from_u128(0xdeadbeef);
        let node = NodeId { name: "M5 Metal".to_string(), hardware: None };
        let line = format_verdict_line(&card_id, "sympy__sympy-22005", true, &node);
        assert!(line.contains("✅"));
        assert!(line.contains("M5 Metal"));
        assert!(line.contains("sympy__sympy-22005"));
    }

    #[test]
    fn test_format_verdict_file() {
        let node = NodeId { name: "BigMama CUDA".to_string(), hardware: None };
        let cards = vec![CardNodeInfo {
            card_id: Uuid::from_u128(0x1),
            node: node.clone(),
            solver_peer_id: Some(Uuid::new_v4()),
        }];
        let mut map = HashMap::new();
        map.insert(node, cards);
        
        let stats = compute_node_stats(&map);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].solved, 1);
        assert_eq!(stats[0].total_cards, 1);
        
        let content = format_verdict_file("swe-bench-verified", 42, &stats);
        assert!(content.contains("BigMama CUDA"));
        assert!(content.contains("seed: 42"));
    }
}
