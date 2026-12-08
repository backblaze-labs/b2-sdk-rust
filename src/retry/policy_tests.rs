use super::Jitter;

#[test]
fn xorshift64_draws_use_the_high_53_bits_of_successive_states() {
    // Start at the canonical xorshift64 state 1, independent of SDK seed mixing.
    let mut jitter = Jitter(1);
    for numerator in [528_452_u64, 562_984_862_711_842, 5_457_771_808_805_060] {
        assert_eq!(jitter.next_unit(), numerator as f64 / (1_u64 << 53) as f64);
    }
}
