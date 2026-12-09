pub fn ordinary(value: u32) { std::hint::black_box(value); }
pub fn integration(value: u32) { std::hint::black_box(value); }
pub fn example(value: u32) { std::hint::black_box(value); }

pub fn run() { ordinary(8); }

#[cfg(test)]
mod tests {
    fn unit(value: u32) { std::hint::black_box(value); }
    #[test]
    fn calls_unit() { unit(16); }
}
