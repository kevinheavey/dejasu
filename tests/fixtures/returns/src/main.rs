use std::hint::black_box;

fn maybe_option(value: bool) -> Option<u32> {
    value.then_some(1)
}

fn maybe_result(value: bool) -> Result<u32, &'static str> {
    if value { Ok(1) } else { Err("no") }
}

fn mixed(value: bool) -> Result<u32, &'static str> {
    if value { Ok(1) } else { Err("no") }
}

fn conditional_use(value: bool) -> Option<u32> {
    if value { Some(1) } else { None }
}

fn carried(value: bool) -> Option<u32> {
    if value { Some(1) } else { Some(2) }
}

fn computed_payload() -> Result<u32, &'static str> {
    Ok(black_box(3))
}

fn forwarded(value: bool) -> Result<u32, &'static str> {
    let result = if value { computed_payload() } else { Ok(4) };
    result
}

fn may_propagate(value: bool) -> Result<u32, &'static str> {
    Ok(mixed(value)? + 1)
}

fn unknown(value: u32) -> Option<u32> {
    black_box(value.checked_add(1))
}

fn feature_return() -> Option<u32> {
    #[cfg(feature = "recover")]
    return None;
    #[cfg(not(feature = "recover"))]
    Some(1)
}

fn feature_use(value: bool) -> Option<u32> {
    if value { Some(1) } else { None }
}

fn callback() -> Option<u32> {
    Some(3)
}

trait PretendUnwrap {
    fn unwrap(self) -> u32;
}

impl PretendUnwrap for Option<u32> {
    fn unwrap(self) -> u32 {
        self.unwrap_or_default()
    }
}

fn custom_unwrap(value: bool) -> Option<u32> {
    if value { Some(1) } else { None }
}

fn main() {
    let flag = black_box(true);
    black_box({ maybe_option(flag) }.unwrap());
    black_box(Option::expect(maybe_option(flag), "some"));
    let returned = maybe_result(flag);
    let number = returned.expect("ok");
    black_box(number);
    black_box(mixed(flag).unwrap());
    black_box(mixed(flag).unwrap_or_default());
    let used = conditional_use(flag);
    if flag {
        black_box(used.unwrap());
    }
    black_box(carried(flag).is_some());
    black_box(forwarded(flag).unwrap());
    black_box(may_propagate(flag).is_err());
    black_box(unknown(black_box(2)).is_some());
    black_box(feature_return().unwrap());
    let used = feature_use(flag);
    #[cfg(not(feature = "recover"))]
    used.unwrap();
    #[cfg(feature = "recover")]
    black_box(used);
    let escaped = black_box(callback as fn() -> Option<u32>);
    black_box(escaped());
    black_box(callback().unwrap());
    black_box(PretendUnwrap::unwrap(custom_unwrap(flag)));
}
