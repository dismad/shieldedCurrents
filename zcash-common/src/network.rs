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

/// Scale a base step (Blossom-era 75s) so calendar density stays roughly even.
/// pre-Blossom (150s) → denser, NU7+ (25s) → coarser.
pub fn era_step(height: u32, base: u32) -> u32 {
    let blossom = Network::Mainnet.blossom_height();
    let nu7 = Network::Mainnet.nu7_height();
    if height < blossom {
        (base / 2).max(1)
    } else if height < nu7 {
        base.max(1)
    } else {
        (base.saturating_mul(3)).max(1)
    }
}
