//! Подпись функции библиотеки как строка: по ней сверяются импорт одного пакета
//! и экспорт другого, и она же попадает в сообщение о расхождении.

use wasmtime::component::types::{ComponentFunc, Type};

pub fn of_function(function: &ComponentFunc) -> String {
    let params: Vec<String> = function.params().map(|(name, ty)| format!("{name}: {}", of_type(&ty))).collect();
    let results: Vec<String> = function.results().map(|ty| of_type(&ty)).collect();
    match results.as_slice() {
        [] => format!("({})", params.join(", ")),
        results => format!("({}) -> {}", params.join(", "), results.join(", ")),
    }
}

fn of_type(ty: &Type) -> String {
    let optional = |ty: Option<Type>| ty.map(|ty| of_type(&ty)).unwrap_or_else(|| "_".to_string());
    match ty {
        Type::Bool => "bool".into(),
        Type::S8 => "s8".into(),
        Type::U8 => "u8".into(),
        Type::S16 => "s16".into(),
        Type::U16 => "u16".into(),
        Type::S32 => "s32".into(),
        Type::U32 => "u32".into(),
        Type::S64 => "s64".into(),
        Type::U64 => "u64".into(),
        Type::Float32 => "f32".into(),
        Type::Float64 => "f64".into(),
        Type::Char => "char".into(),
        Type::String => "string".into(),
        Type::List(list) => format!("list<{}>", of_type(&list.ty())),
        Type::Record(record) => {
            let fields: Vec<String> = record.fields().map(|field| format!("{}: {}", field.name, of_type(&field.ty))).collect();
            format!("record {{ {} }}", fields.join(", "))
        }
        Type::Tuple(tuple) => format!("tuple<{}>", tuple.types().map(|ty| of_type(&ty)).collect::<Vec<_>>().join(", ")),
        Type::Variant(variant) => {
            let cases: Vec<String> = variant.cases().map(|case| format!("{}({})", case.name, optional(case.ty))).collect();
            format!("variant {{ {} }}", cases.join(", "))
        }
        Type::Enum(names) => format!("enum {{ {} }}", names.names().collect::<Vec<_>>().join(", ")),
        Type::Option(option) => format!("option<{}>", of_type(&option.ty())),
        Type::Result(result) => format!("result<{}, {}>", optional(result.ok()), optional(result.err())),
        Type::Flags(flags) => format!("flags {{ {} }}", flags.names().collect::<Vec<_>>().join(", ")),
        // Объекты, потоки и прочее между пакетами не проходят: экземпляр живёт один вызов.
        _ => "resource".into(),
    }
}
