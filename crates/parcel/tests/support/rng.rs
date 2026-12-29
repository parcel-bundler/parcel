//! Deterministic random numbers for replayable oracle tests.

pub struct Rng(u64);

impl Rng {
  pub fn new(seed: u64) -> Self {
    Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1)
  }

  fn next(&mut self) -> u64 {
    // xorshift64*
    let mut x = self.0;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    self.0 = x;
    x.wrapping_mul(0x2545F4914F6CDD1D)
  }

  pub fn below(&mut self, n: usize) -> usize {
    (self.next() % n as u64) as usize
  }

  pub fn chance(&mut self, percent: u64) -> bool {
    self.next() % 100 < percent
  }
}
