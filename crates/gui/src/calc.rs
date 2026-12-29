//! Arithmetic in a number box: `24 * 3`, `(100 + 20) / 4`, `-5 + 2.5`, `2 ** 10`, `root(9)`, `root(27, 3)`. Numbers, `+ - * /`, `**` (power), `root(x)` and `root(x, n)`
//! (the n-th root of x), brackets and a sign, nothing else: no variables and no other functions, so what is typed is always just a sum that is
//! worked out when it is submitted.

/// What a number box lets through while typing: digits, `.`, the operators, brackets, commas, spaces and letters (so that `root` can be typed;
/// any other name is refused when the sum is worked out).
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '*' | '/' | '(' | ')' | ' ' | ',')).collect()
}

/// Whether the text is one number (with an optional sign) rather than a sum: those are applied as they are typed, sums when submitted.
pub fn is_plain(text: &str) -> bool {
    let t = text.trim();
    let t = t.strip_prefix(['-', '+']).unwrap_or(t);
    !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// The value of `text`, or what is wrong with it.
pub fn eval(text: &str) -> Result<f64, String> {
    // `2 3` is two numbers, not twenty-three
    let all: Vec<char> = text.chars().collect();
    let numeric = |c: char| c.is_ascii_digit() || c == '.';
    for (i, c) in all.iter().enumerate() {
        if c.is_whitespace() {
            let before = all[..i].iter().rev().find(|c| !c.is_whitespace()).copied();
            let after = all[i..].iter().find(|c| !c.is_whitespace()).copied();
            if before.is_some_and(numeric) && after.is_some_and(numeric) {
                return Err("two numbers with nothing between them".into());
            }
        }
    }
    let mut p = Parser { chars: all.into_iter().filter(|c| !c.is_whitespace()).collect(), at: 0 };
    if p.chars.is_empty() {
        return Err("nothing typed".into());
    }
    let v = p.sum()?;
    if let Some(c) = p.chars.get(p.at) {
        return Err(format!("unexpected `{c}`"));
    }
    if v.is_nan() {
        Err("that is not a real number".into())
    } else if v.is_finite() {
        Ok(v)
    } else {
        Err("the result is too large".into())
    }
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// `**` (a power), as opposed to one `*` (a product).
    fn at_power(&self) -> bool {
        self.peek() == Some('*') && self.chars.get(self.at + 1) == Some(&'*')
    }

    /// `term (('+' | '-') term)*`
    fn sum(&mut self) -> Result<f64, String> {
        let mut v = self.product()?;
        while let Some(op @ ('+' | '-')) = self.peek() {
            self.at += 1;
            let r = self.product()?;
            v = if op == '+' { v + r } else { v - r };
        }
        Ok(v)
    }

    /// `unary (('*' | '/') unary)*`
    fn product(&mut self) -> Result<f64, String> {
        let mut v = self.unary()?;
        while let Some(op @ ('*' | '/')) = self.peek().filter(|_| !self.at_power()) {
            self.at += 1;
            let r = self.unary()?;
            if op == '/' && r == 0.0 {
                return Err("cannot divide by zero".into());
            }
            v = if op == '*' { v * r } else { v / r };
        }
        Ok(v)
    }

    fn unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some('-') => {
                self.at += 1;
                Ok(-self.unary()?)
            }
            Some('+') => {
                self.at += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }

    /// `primary ('**' unary)?`: the exponent is a whole unary, so `2 ** 3 ** 2` is `2 ** 9` and `2 ** -1` is a half, while `-2 ** 2` is `-(2 ** 2)`.
    fn power(&mut self) -> Result<f64, String> {
        let base = self.primary()?;
        if !self.at_power() {
            return Ok(base);
        }
        self.at += 2;
        let exp = self.unary()?;
        let v = if exp.fract() == 0.0 && exp.abs() < 1024.0 { base.powi(exp as i32) } else { base.powf(exp) };
        if v.is_nan() {
            return Err("a negative number has no real power like that".into());
        }
        Ok(v)
    }

    /// `root(x)`: the square root of x; `root(x, n)`: the n-th root of x. A negative x has a real root only for an odd whole n.
    fn root(&mut self) -> Result<f64, String> {
        if self.peek() != Some('(') {
            return Err("root needs brackets: root(9) or root(27, 3)".into());
        }
        self.at += 1;
        let x = self.sum()?;
        // `root(x)` is a square root; `root(x, n)` is the n-th root
        let n = if self.peek() == Some(',') {
            self.at += 1;
            self.sum()?
        } else {
            2.0
        };
        if self.peek() != Some(')') {
            return Err("a bracket is not closed".into());
        }
        self.at += 1;
        if n == 0.0 {
            return Err("there is no zeroth root".into());
        }
        let odd = n.fract() == 0.0 && (n as i64) % 2 != 0;
        if x < 0.0 && !odd {
            return Err("a negative number has no real root like that".into());
        }
        let r = x.abs().powf(1.0 / n);
        // 27 ** (1/3) comes out a hair off 3: when a whole number is the root, say so
        let whole = r.round();
        let r = if whole.powf(n.abs()) > 0.0 && (whole.powf(n) - x.abs()).abs() <= 1e-9 * x.abs().max(1.0) { whole } else { r };
        Ok(if x < 0.0 { -r } else { r })
    }

    fn primary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some('(') => {
                self.at += 1;
                let v = self.sum()?;
                if self.peek() != Some(')') {
                    return Err("a bracket is not closed".into());
                }
                self.at += 1;
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => {
                let start = self.at;
                while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
                    self.at += 1;
                }
                let s: String = self.chars[start..self.at].iter().collect();
                s.parse::<f64>().map_err(|_| format!("`{s}` is not a number"))
            }
            Some(c) if c.is_ascii_alphabetic() => {
                let start = self.at;
                while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                    self.at += 1;
                }
                let name: String = self.chars[start..self.at].iter().collect();
                if name.eq_ignore_ascii_case("root") {
                    self.root()
                } else {
                    Err(format!("`{name}` is not available: the only name is root(x) or root(x, n)"))
                }
            }
            Some(c) => Err(format!("unexpected `{c}`")),
            None => Err("the sum ends too soon".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_operations_with_the_usual_precedence() {
        assert_eq!(eval("2+3"), Ok(5.0));
        assert_eq!(eval("10 - 4"), Ok(6.0));
        assert_eq!(eval("6*7"), Ok(42.0));
        assert_eq!(eval("9/2"), Ok(4.5));
        assert_eq!(eval("2+3*4"), Ok(14.0));
        assert_eq!(eval("100 - 20 - 5"), Ok(75.0), "left to right");
        assert_eq!(eval("100 / 5 / 2"), Ok(10.0));
        assert_eq!(eval("(2+3)*4"), Ok(20.0));
        assert_eq!(eval("((1+1))*((2))"), Ok(4.0));
    }

    /// P, E, then M and D (equal rank, left to right), then A and S (equal rank, left to right).
    #[test]
    fn the_order_of_operations_is_pemdas() {
        // parentheses first
        assert_eq!(eval("2 * (3 + 4)"), Ok(14.0));
        assert_eq!(eval("(2 + 3) ** 2"), Ok(25.0));
        assert_eq!(eval("2 ** (1 + 2)"), Ok(8.0));
        assert_eq!(eval("((2 + 3) * (4 - 1)) ** 2"), Ok(225.0));
        // then exponents, before multiplication, division, addition and subtraction
        assert_eq!(eval("2 + 3 ** 2"), Ok(11.0));
        assert_eq!(eval("2 * 3 ** 2"), Ok(18.0));
        assert_eq!(eval("100 / 2 ** 2"), Ok(25.0));
        assert_eq!(eval("10 - 2 ** 3"), Ok(2.0));
        assert_eq!(eval("2 ** 3 * 2"), Ok(16.0));
        assert_eq!(eval("-3 ** 2"), Ok(-9.0), "the exponent goes before the minus sign");
        assert_eq!(eval("(-3) ** 2"), Ok(9.0));
        assert_eq!(eval("2 ** 2 ** 3"), Ok(256.0), "exponents stack from the right");
        // then multiplication and division share a rank: left to right, whichever comes first
        assert_eq!(eval("8 / 2 * 4"), Ok(16.0));
        assert_eq!(eval("8 * 2 / 4"), Ok(4.0));
        assert_eq!(eval("6 / 2 * (1 + 2)"), Ok(9.0));
        assert_eq!(eval("2 + 6 / 3 * 2"), Ok(6.0));
        assert_eq!(eval("100 / 10 / 5"), Ok(2.0));
        // then addition and subtraction share a rank: left to right
        assert_eq!(eval("10 - 3 + 2"), Ok(9.0));
        assert_eq!(eval("10 + 3 - 2"), Ok(11.0));
        assert_eq!(eval("10 - 3 - 2"), Ok(5.0));
        assert_eq!(eval("1 - 2 + 3 - 4 + 5"), Ok(3.0));
        // all of it together
        assert_eq!(eval("3 + 4 * 2 / (1 - 5) ** 2 ** 2"), Ok(3.03125));
        assert_eq!(eval("2 + 3 * 4 ** 2 - 10 / 5"), Ok(48.0));
        // a root is a function: what is inside its brackets is worked out first, and the result takes part like any number
        assert_eq!(eval("1 + root(2 + 7, 2) * 2"), Ok(7.0));
        assert_eq!(eval("root(4 ** 2, 2) ** 2"), Ok(16.0));
        assert_eq!(eval("-root(9, 2)"), Ok(-3.0));
    }

    #[test]
    fn powers_and_roots() {
        assert_eq!(eval("2 ** 10"), Ok(1024.0));
        assert_eq!(eval("2**3**2"), Ok(512.0), "right to left, as in mathematics");
        assert_eq!(eval("2 ** -1"), Ok(0.5));
        assert_eq!(eval("-2 ** 2"), Ok(-4.0));
        assert_eq!(eval("(-2) ** 2"), Ok(4.0));
        assert_eq!(eval("2 * 3 ** 2"), Ok(18.0), "a power binds tighter than a product");
        assert_eq!(eval("4 ** 0.5"), Ok(2.0));
        assert_eq!(eval("0 ** 0"), Ok(1.0));
        assert_eq!(eval("2 * 3"), Ok(6.0), "one star is still a product");
        assert_eq!(eval("root(9)"), Ok(3.0), "on its own it is a square root");
        assert_eq!(eval("root(2)").map(|r| (r - std::f64::consts::SQRT_2).abs() < 1e-12), Ok(true));
        assert_eq!(eval("root(144)"), Ok(12.0));
        assert_eq!(eval("root(25 + 11)"), Ok(6.0));
        assert_eq!(eval("root(16) + root(27, 3)"), Ok(7.0));
        assert_eq!(eval("root(27, 3)"), Ok(3.0));
        assert_eq!(eval("root(16, 2)"), Ok(4.0));
        assert_eq!(eval("ROOT( 81 , 4 )"), Ok(3.0));
        assert_eq!(eval("root(-27, 3)"), Ok(-3.0), "an odd root of a negative number is real");
        assert!(eval("root(-4)").is_err(), "no real square root of a negative number");
        assert_eq!(eval("root(2 ** 10, 5) + 1"), Ok(5.0));
        assert_eq!(eval("root(1000000, 6)"), Ok(10.0));
        assert_eq!(eval("root(0, 3)"), Ok(0.0));
        assert_eq!(eval("root(8, -3)"), Ok(0.5));
        let r = eval("root(2, 2)").unwrap();
        assert!((r - std::f64::consts::SQRT_2).abs() < 1e-12, "{r}");
        assert!((eval("root(10, 3) ** 3").unwrap() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn signs_and_decimals() {
        assert_eq!(eval("-5"), Ok(-5.0));
        assert_eq!(eval("-5 + 2.5"), Ok(-2.5));
        assert_eq!(eval("3 * -2"), Ok(-6.0));
        assert_eq!(eval("--4"), Ok(4.0));
        assert_eq!(eval("+7"), Ok(7.0));
        assert_eq!(eval(".5 * 4"), Ok(2.0));
        assert_eq!(eval("5. + 1"), Ok(6.0));
        assert_eq!(eval("  1 +  1 "), Ok(2.0));
    }

    #[test]
    fn nothing_but_numbers_is_accepted() {
        for bad in ["", "  ", "pi * 2", "x + 1", "2 +", "* 3", "2 3", "(1 + 2", "1 + 2)", "1..2", "sin(1)", "1e3", "2^3", "2 % 3", "()", "1 +* 2", "2 ** ", "root", "root()", "root(8,)", "root(1, 2, 3)", "root 8, 3", "root(8, 3", "root(8, 0)", "root(-4, 2)", "root(-8, 2)", "(-8) ** 0.5", "1 *** 2", "10 ** 400"] {
            assert!(eval(bad).is_err(), "`{bad}` should be refused");
        }
        assert_eq!(eval("1/0"), Err("cannot divide by zero".into()));
        assert!(eval("1/(2-2)").is_err());
        assert!(eval(&format!("{}*{}", "9".repeat(200), "9".repeat(200))).is_err(), "too large to hold");
    }

    #[test]
    fn typing_keeps_only_what_a_sum_can_hold() {
        assert_eq!(clean("1a2 + (3*4)/5 = x"), "1a2 + (3*4)/5  x");
        assert_eq!(clean("root(27, 3) ** 2 ?!"), "root(27, 3) ** 2 ");
        assert_eq!(clean("1_000"), "1000");
        assert!(is_plain("12.5") && is_plain("-3") && is_plain(" 7 ") && is_plain("+2"));
        assert!(!is_plain("1+2") && !is_plain("-") && !is_plain("") && !is_plain("2*3") && !is_plain("(4)"));
    }
}
