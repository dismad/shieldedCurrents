#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Mainnet,
    Testnet,
}

impl Network {
    pub const fn nu8_height(self) -> u64 {
        match self {
            Network::Mainnet => 3_685_000,
            Network::Testnet => 4_726_000,
        }
    }
}

impl Network {
    pub const fn blossom_height(self) -> u32 {
        match self {
            Network::Mainnet => 653_600,
            Network::Testnet => 0, // testnet has no Blossom equivalent in these tools
        }
    }

    pub const fn nu7_height(self) -> u32 {
        match self {
            Network::Mainnet => 3_543_405,
            Network::Testnet => 0,
        }
    }
}
