//! Отказ разбора JSON словами V8: их несёт диагностика движка (`JSON.parse`).

use serde_json::Value;

/// Разобрать JSON; отказ — сообщение `SyntaxError` движка V8.
pub fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|error| {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut parser = Parser { units: &units, at: 0 };
        // Глубину и числа вне диапазона V8 принимает, serde — нет: тогда отказ остаётся его.
        parser.document().err().unwrap_or_else(|| error.to_string())
    })
}

struct Parser<'a> {
    units: &'a [u16],
    at: usize,
}

type Step = Result<(), String>;

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.units.get(self.at).map(|unit| char::from_u32(u32::from(*unit)).unwrap_or('\u{fffd}'))
    }

    /// Отказ с местом: позиция, строка и столбец — с единицы.
    fn fail(&self, what: &str) -> Step {
        let before = &self.units[..self.at];
        // Перевод строки — `\n`, `\r` и их пара как один.
        let breaks: Vec<usize> = (0..before.len()).filter(|&index| before[index] == 10 || (before[index] == 13 && self.units.get(index + 1) != Some(&10))).collect();
        let column = self.at - breaks.last().map_or(0, |index| index + 1) + 1;
        Err(format!("{what} in JSON at position {} (line {} column {column})", self.at, breaks.len() + 1))
    }

    /// Неожиданный знак: у конца текста, числа и строки слова свои, остальное показано с окружением.
    fn unexpected(&self, expected: Option<&str>) -> Step {
        const AROUND: usize = 10;
        if let Some(expected) = expected {
            return self.fail(expected);
        }
        let Some(token) = self.peek() else { return Err("Unexpected end of JSON input".to_string()) };
        match token {
            '-' | '0'..='9' => return self.fail("Unexpected number"),
            '"' => return self.fail("Unexpected string"),
            _ => {}
        }
        let (length, text) = (self.units.len(), |from: usize, to: usize| String::from_utf16_lossy(&self.units[from..to]));
        let whole = text(0, length);
        if matches!(whole.as_str(), "NaN" | "Infinity" | "undefined" | "[object Object]") {
            return Err(format!("\"{whole}\" is not valid JSON"));
        }
        let shown = if length <= AROUND * 2 {
            format!("\"{whole}\"")
        } else if self.at < AROUND {
            format!("\"{}\"...", text(0, self.at + AROUND))
        } else if self.at < length - AROUND {
            format!("...\"{}\"...", text(self.at - AROUND, self.at + AROUND))
        } else {
            format!("...\"{}\"", text(self.at - AROUND, length))
        };
        Err(format!("Unexpected token '{}', {shown} is not valid JSON", String::from_utf16_lossy(&self.units[self.at..self.at + 1])))
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.at += 1;
        }
    }

    fn document(&mut self) -> Step {
        self.value()?;
        self.space();
        if self.at < self.units.len() { self.fail("Unexpected non-whitespace character after JSON").map_err(|text| text.replacen(" in JSON at", " at", 1)) } else { Ok(()) }
    }

    fn value(&mut self) -> Step {
        self.space();
        match self.peek() {
            Some('"') => self.string(),
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('-' | '0'..='9') => self.number(),
            Some('t') => self.word("true"),
            Some('f') => self.word("false"),
            Some('n') => self.word("null"),
            _ => self.unexpected(None),
        }
    }

    fn word(&mut self, word: &str) -> Step {
        for expected in word.chars() {
            if self.peek() != Some(expected) {
                return self.unexpected(None);
            }
            self.at += 1;
        }
        Ok(())
    }

    fn array(&mut self) -> Step {
        self.at += 1;
        self.space();
        if self.peek() == Some(']') {
            self.at += 1;
            return Ok(());
        }
        loop {
            self.value()?;
            self.space();
            match self.peek() {
                Some(',') => self.at += 1,
                Some(']') => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return self.unexpected(Some("Expected ',' or ']' after array element")),
            }
        }
    }

    fn object(&mut self) -> Step {
        self.at += 1;
        self.space();
        if self.peek() == Some('}') {
            self.at += 1;
            return Ok(());
        }
        let mut expected = "Expected property name or '}'";
        loop {
            self.space();
            if self.peek() != Some('"') {
                return self.unexpected(Some(expected));
            }
            self.string()?;
            self.space();
            if self.peek() != Some(':') {
                return self.unexpected(Some("Expected ':' after property name"));
            }
            self.at += 1;
            self.value()?;
            self.space();
            match self.peek() {
                Some(',') => self.at += 1,
                Some('}') => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return self.unexpected(Some("Expected ',' or '}' after property value")),
            }
            expected = "Expected double-quoted property name";
        }
    }

    fn string(&mut self) -> Step {
        self.at += 1;
        loop {
            match self.peek() {
                None => return self.fail("Unterminated string"),
                Some('"') => {
                    self.at += 1;
                    return Ok(());
                }
                Some('\\') => {
                    self.at += 1;
                    match self.peek() {
                        None => return self.unexpected(None),
                        Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => self.at += 1,
                        Some('u') => {
                            self.at += 1;
                            for _ in 0..4 {
                                match self.peek() {
                                    Some(digit) if digit.is_ascii_hexdigit() => self.at += 1,
                                    _ => return self.fail("Bad Unicode escape"),
                                }
                            }
                        }
                        Some(_) => return self.fail("Bad escaped character"),
                    }
                }
                Some(symbol) if (symbol as u32) < 0x20 => return self.fail("Bad control character in string literal"),
                Some(_) => self.at += 1,
            }
        }
    }

    fn digits(&mut self) -> bool {
        let from = self.at;
        while matches!(self.peek(), Some('0'..='9')) {
            self.at += 1;
        }
        self.at > from
    }

    fn number(&mut self) -> Step {
        if self.peek() == Some('-') {
            self.at += 1;
            if !matches!(self.peek(), Some('0'..='9')) {
                return self.fail("No number after minus sign");
            }
        }
        if self.peek() == Some('0') {
            self.at += 1;
            if matches!(self.peek(), Some('0'..='9')) {
                return self.fail("Unexpected number");
            }
        } else {
            self.digits();
        }
        if self.peek() == Some('.') {
            self.at += 1;
            if !self.digits() {
                return self.fail("Unterminated fractional number");
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.at += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.at += 1;
            }
            if !self.digits() {
                return self.fail("Exponent part is missing a number");
            }
        }
        Ok(())
    }
}
