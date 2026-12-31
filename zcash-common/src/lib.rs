//! Shared types and helpers for the shieldedCurrents tools.

pub mod amount;
pub mod error;
pub mod network;
pub mod tx;

pub use tx::TxId;

pub use amount::Amount;
pub use error::Error;
pub use network::Network;
pub use network::era_step;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_roundtrip() {
        let a = Amount::from_zec(1.5);
        assert_eq!(a.0, 150_000_000);
        assert!((a.to_zec() - 1.5).abs() < 1e-8);
    }

    #[test]
    fn network_heights() {
        assert_eq!(Network::Mainnet.nu8_height(), 3_685_000);
        assert_eq!(Network::Testnet.nu8_height(), 4_726_000);
    }
}
