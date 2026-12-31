//! Печать, которой не страшен закрытый вывод (`burnex run … | head -1`): стандартные
//! макросы на нём паникуют, а прогон обязан дойти до конца — его результат в журнале.
//! Крейт командной строки берёт их вместо стандартных: `#[macro_use] extern crate burnex_base;`.

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{ let _ = ::std::io::Write::write_fmt(&mut ::std::io::stdout(), format_args!($($arg)*)); }};
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {{ let _ = ::std::io::Write::write_fmt(&mut ::std::io::stdout(), format_args!("{}\n", format_args!($($arg)*))); }};
}

#[macro_export]
macro_rules! eprintln {
    ($($arg:tt)*) => {{ let _ = ::std::io::Write::write_fmt(&mut ::std::io::stderr(), format_args!("{}\n", format_args!($($arg)*))); }};
}
