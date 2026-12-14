use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrivateNetworkTemplate {
    SingleValidator,
    FourValidators,
    SevenNodeLab,
}

impl PrivateNetworkTemplate {
    pub const ALL: [Self; 3] = [
        Self::SingleValidator,
        Self::FourValidators,
        Self::SevenNodeLab,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SingleValidator => "Single validator",
            Self::FourValidators => "Four validators",
            Self::SevenNodeLab => "Seven-node lab",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::SingleValidator => "One local consensus node for minimal private testing.",
            Self::FourValidators => "Four consensus nodes for dBFT quorum practice.",
            Self::SevenNodeLab => "Four validators plus RPC, state, and indexer operators.",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::SingleValidator => "single-validator",
            Self::FourValidators => "four-validators",
            Self::SevenNodeLab => "seven-node-lab",
        }
    }

    pub fn from_id(value: &str) -> Option<Self> {
        match value {
            "single-validator" => Some(Self::SingleValidator),
            "four-validators" => Some(Self::FourValidators),
            "seven-node-lab" => Some(Self::SevenNodeLab),
            _ => None,
        }
    }
}

impl fmt::Display for PrivateNetworkTemplate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}
