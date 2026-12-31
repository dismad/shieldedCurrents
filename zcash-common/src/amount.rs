/// Amount in zatoshis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Amount(pub i64);

impl Amount {
    pub const COIN: i64 = 100_000_000;

    pub fn from_zec(zec: f64) -> Self {
        Self((zec * Self::COIN as f64).round() as i64)
    }

    pub fn to_zec(self) -> f64 {
        self.0 as f64 / Self::COIN as f64
    }
}
