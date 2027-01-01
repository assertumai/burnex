//! Общие модули страницы (`src/parts/ui/daemon/sharedModules.ts`): имена, которые виджет или плагин вправе
//! импортировать, и переходники `/shared/<сегмент>.js`, отдающие экземпляры самой страницы.

use serde_json::{Map, Value, json};

/// Запись таблицы общих модулей.
#[derive(Debug)]
pub struct Shared {
    pub specifier: &'static str,
    /// Сегмент адреса: в имени модуля бывает `/`.
    pub segment: &'static str,
    pub has_default: bool,
    pub names: &'static [&'static str],
}

/// Версия таблицы (`SHARED_MODULE_TABLE_VERSION`): её печатает `burnex widgets`.
pub const TABLE_VERSION: u32 = 4;

/// Таблица; с таблицей движка на Node её сверяет `tests/widgets.rs`.
pub const SHARED: &[Shared] = &[
    Shared {
        specifier: "react",
        segment: "react",
        has_default: true,
        names: &["Fragment", "StrictMode", "Suspense", "Children", "Component", "PureComponent", "createContext", "createElement", "createRef", "cloneElement", "forwardRef", "isValidElement", "lazy", "memo", "startTransition", "useCallback", "useContext", "useDebugValue", "useDeferredValue", "useEffect", "useId", "useImperativeHandle", "useInsertionEffect", "useLayoutEffect", "useMemo", "useReducer", "useRef", "useState", "useSyncExternalStore", "useTransition", "version"],
    },
    Shared {
        specifier: "react-dom",
        segment: "react-dom",
        has_default: true,
        names: &["createPortal", "flushSync", "unstable_batchedUpdates", "version"],
    },
    Shared {
        specifier: "react/jsx-runtime",
        segment: "jsx-runtime",
        has_default: false,
        names: &["Fragment", "jsx", "jsxs"],
    },
    Shared {
        specifier: "cordis",
        segment: "cordis",
        has_default: false,
        names: &["Context", "Service", "Fiber"],
    },
    Shared {
        specifier: "@burnex/slots",
        segment: "burnex-slots",
        has_default: false,
        names: &["slot", "ROOT", "NAV", "NAV_ACTIONS", "SCREEN", "SCREEN_FRAME", "ROUTE_TARGET", "ROUTES_LISTING_KEY", "elementSlotComponent"],
    },
    Shared {
        specifier: "@burnex/ui",
        segment: "burnex-ui",
        has_default: false,
        names: &["Button", "Card", "CardHeader", "CardTitle", "CardDescription", "CardContent", "CardFooter", "Table", "TableHeader", "TableBody", "TableFooter", "TableRow", "TableHead", "TableCell", "TableCaption", "Dialog", "DialogTrigger", "DialogContent", "DialogHeader", "DialogFooter", "DialogTitle", "DialogDescription", "Tabs", "TabsList", "TabsTrigger", "TabsContent", "Select", "SelectTrigger", "SelectValue", "SelectContent", "SelectItem", "Badge", "statusBadgeVariant", "Label", "Separator", "Alert", "AlertTitle", "AlertDescription", "Switch", "Combobox", "PageHeader", "EmptyState", "Input", "Icon", "IconValue", "ICON_NAMES", "IMAGE_ICON_PREFIX", "TEXT_ICON_PREFIX", "iconGlyphs", "isIconName"],
    },
];

/// Прежние имена: виджеты, написанные до переименования, импортируют их.
const LEGACY: [(&str, &str); 2] = [("@stepcast/slots", "@burnex/slots"), ("@stepcast/ui", "@burnex/ui")];

pub fn shared(specifier: &str) -> Option<&'static Shared> {
    SHARED.iter().find(|entry| entry.specifier == specifier)
}

/// Карта имён страницы: имя модуля → адрес переходника.
pub fn import_map() -> Map<String, Value> {
    let current = SHARED.iter().map(|entry| (entry.specifier, entry.specifier));
    current.chain(LEGACY).filter_map(|(name, target)| Some((name.to_string(), json!(format!("/shared/{}.js", shared(target)?.segment))))).collect()
}

/// Пакет npm, которому принадлежит имя: `react/jsx-runtime` → `react`.
pub fn package_of(specifier: &str) -> &str {
    let depth = if specifier.starts_with('@') { 2 } else { 1 };
    specifier.match_indices('/').nth(depth - 1).map_or(specifier, |(at, _)| &specifier[..at])
}

/// Имена таблицы из одного пакета, в кавычках через запятую; пусто — пакета в таблице нет.
pub fn specifiers_of(package: &str) -> String {
    let names: Vec<String> = SHARED.iter().filter(|entry| package_of(entry.specifier) == package).map(|entry| format!("\"{}\"", entry.specifier)).collect();
    names.join(", ")
}

/// Переходник: берёт опубликованный страницей экземпляр и отдаёт его имена.
pub fn shared_module(segment: &str) -> Option<String> {
    let entry = SHARED.iter().find(|entry| entry.segment == segment)?;
    let specifier = entry.specifier;
    let mut text = format!(
        "const runtime = globalThis[\"__burnexWidgetRuntime\"];\nconst mod = runtime === undefined ? undefined : runtime[\"{specifier}\"];\nif (mod === undefined) {{\n  throw new Error(\"Экземпляр «{specifier}» не опубликован витриной: откройте этот адрес со страницы stepcast, а не напрямую\");\n}}\n"
    );
    for name in entry.names {
        text.push_str(&format!("export const {name} = mod[\"{name}\"];\n"));
    }
    if entry.has_default {
        text.push_str("export default mod.default ?? mod;\n");
    }
    Some(text)
}
