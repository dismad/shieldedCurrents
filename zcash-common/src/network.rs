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
