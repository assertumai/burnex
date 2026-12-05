/**
 * Форматирование величин — реэкспорт общего с демоном модуля.
 *
 * Сами правила лежат в `src/parts/ui/format.ts`: они чистые, и там их достаёт
 * обычный тест (`test/ui-format.test.ts`). Здесь остаётся привычный витрине
 * путь импорта, тот же, что у `router.tsx` над `routes.ts`.
 */

export {
  costTitle,
  fmtBytes,
  fmtCost,
  fmtDuration,
  fmtMoney,
  fmtRelative,
  fmtSpan,
  fmtTime,
  fmtTokens,
  pluralRuns,
} from '../../src/parts/ui/format';

/**
 * Источник значения конфигурации словами витрины. Встроенное умолчание демон
 * называет русским словом своего журнала конфигурации — браузер говорит
 * по-английски; путь файла остаётся путём.
 */
export function configSourceLabel(file: string): string {
  return file === 'встроенное умолчание' ? 'built-in default' : file;
}
