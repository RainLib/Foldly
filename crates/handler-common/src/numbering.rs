/// Formats the label of a DrawingML automatic bullet.
pub fn drawingml_number(scheme: &str, value: usize) -> String {
    let scheme = scheme.to_ascii_lowercase();
    let number = if scheme.starts_with("alphalc") {
        alphabetic(value, b'a')
    } else if scheme.starts_with("alphauc") {
        alphabetic(value, b'A')
    } else if scheme.starts_with("romanlc") {
        roman(value).to_ascii_lowercase()
    } else if scheme.starts_with("romanuc") {
        roman(value)
    } else {
        value.to_string()
    };

    if scheme.ends_with("parenboth") {
        format!("({number})")
    } else if scheme.ends_with("parenr") {
        format!("{number})")
    } else if scheme.ends_with("minus") {
        format!("- {number} -")
    } else if scheme.ends_with("plain") {
        number
    } else {
        format!("{number}.")
    }
}

fn alphabetic(mut value: usize, base: u8) -> String {
    value = value.max(1);
    let mut letters = Vec::new();
    while value > 0 {
        value -= 1;
        letters.push(char::from(base + (value % 26) as u8));
        value /= 26;
    }
    letters.into_iter().rev().collect()
}

fn roman(mut value: usize) -> String {
    // DrawingML startAt is limited to 32767. Keep larger overflow labels compact.
    if value == 0 || value > 32767 {
        return value.to_string();
    }
    let mut answer = String::new();
    for (amount, label) in [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ] {
        while value >= amount {
            value -= amount;
            answer.push_str(label);
        }
    }
    answer
}
