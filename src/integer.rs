use std::fmt::Display;
use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};

enum Operator {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    And,
    Or,
    Xor,
}

pub(crate) struct Operation {
    operator: Operator,
    bits: u32,
    signed: bool,
    rust_type: String,
}

impl Operation {
    pub(crate) fn parse(operator: &str, bits: &str, signed: &str, rust_type: &str) -> Result<Self> {
        let operator = match operator {
            "+" => Operator::Add,
            "-" => Operator::Sub,
            "*" => Operator::Mul,
            "/" => Operator::Div,
            "%" => Operator::Rem,
            "<<" => Operator::Shl,
            ">>" => Operator::Shr,
            "&" => Operator::And,
            "|" => Operator::Or,
            "^" => Operator::Xor,
            _ => bail!("unknown integer operator {operator:?}"),
        };
        let bits = bits.parse().context("read integer width")?;
        ensure!((1..=128).contains(&bits), "invalid integer width {bits}");
        let signed = match signed {
            "0" => false,
            "1" => true,
            _ => bail!("invalid integer signedness {signed:?}"),
        };
        Ok(Self {
            operator,
            bits,
            signed,
            rust_type: rust_type.to_owned(),
        })
    }

    pub(crate) fn evaluate(&self, left: &str, right: &str) -> Option<String> {
        let padding = 128 - self.bits;
        if self.signed {
            let left = number::<i128>(left)?;
            let min = i128::MIN >> padding;
            let max = i128::MAX >> padding;
            let value = match self.operator {
                Operator::Shl => (left << self.shift(right)? << padding) >> padding,
                Operator::Shr => left >> self.shift(right)?,
                _ => {
                    let right = number::<i128>(right)?;
                    if matches!(self.operator, Operator::Div | Operator::Rem)
                        && left == min
                        && right == -1
                    {
                        return None;
                    }
                    left.checked_binary(&self.operator, right)?
                }
            };
            (min..=max).contains(&value).then(|| self.render(value))
        } else {
            let left = number::<u128>(left)?;
            let max = u128::MAX >> padding;
            let value = match self.operator {
                Operator::Shl => (left << self.shift(right)?) & max,
                Operator::Shr => left >> self.shift(right)?,
                _ => left.checked_binary(&self.operator, number::<u128>(right)?)?,
            };
            (value <= max).then(|| self.render(value))
        }
    }

    fn shift(&self, value: &str) -> Option<u32> {
        let amount = number::<u32>(value)?;
        (amount < self.bits).then_some(amount)
    }

    fn render(&self, value: impl Display) -> String {
        format!("{value} ({})", self.rust_type)
    }
}

fn number<T: FromStr>(value: &str) -> Option<T> {
    value.split(' ').next()?.parse().ok()
}

trait Checked: Sized {
    fn checked_binary(self, operator: &Operator, right: Self) -> Option<Self>;
}

macro_rules! checked_operators {
    ($ty:ty) => {
        impl Checked for $ty {
            fn checked_binary(self, operator: &Operator, right: Self) -> Option<Self> {
                match operator {
                    Operator::Add => self.checked_add(right),
                    Operator::Sub => self.checked_sub(right),
                    Operator::Mul => self.checked_mul(right),
                    Operator::Div => self.checked_div(right),
                    Operator::Rem => self.checked_rem(right),
                    Operator::And => Some(self & right),
                    Operator::Or => Some(self | right),
                    Operator::Xor => Some(self ^ right),
                    Operator::Shl | Operator::Shr => {
                        unreachable!("shifts are checked against the operand width")
                    }
                }
            }
        }
    };
}

checked_operators!(i128);
checked_operators!(u128);

#[cfg(test)]
mod tests {
    use super::Operation;

    #[test]
    fn arithmetic_obeys_the_target_width() {
        let narrow_signed = |operator| Operation::parse(operator, "8", "1", "i8").unwrap();
        assert_eq!(
            narrow_signed("<<").evaluate("1 (i8)", "7 (u32)").as_deref(),
            Some("-128 (i8)")
        );
        assert_eq!(narrow_signed("<<").evaluate("1 (i8)", "8 (u32)"), None);
        assert_eq!(narrow_signed("%").evaluate("-128 (i8)", "-1 (i8)"), None);
        assert_eq!(
            narrow_signed("%").evaluate("-7 (i8)", "3 (i8)").as_deref(),
            Some("-1 (i8)")
        );
        let addition = Operation::parse("+", "128", "0", "u128").unwrap();
        assert_eq!(addition.evaluate(&u128::MAX.to_string(), "1 (u128)"), None);
        assert_eq!(
            addition.evaluate(&(u128::MAX - 1).to_string(), "1 (u128)"),
            Some(format!("{} (u128)", u128::MAX))
        );
    }
}
