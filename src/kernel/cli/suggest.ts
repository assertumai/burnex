/**
 * Подсказка «возможно, вы имели в виду»: ближайшие по расстоянию
 * редактирования имена из закрытого перечня. Опечатка в имени команды или
 * флага — самая частая ошибка набора, и ответ на неё — одно-два имени, а не
 * весь перечень.
 */

/** Расстояние Дамерау — Левенштейна (с перестановкой соседних букв: `lnit` → `lint`). */
export function editDistance(a: string, b: string): number {
  const rows = a.length + 1;
  const cols = b.length + 1;
  const table: number[][] = Array.from({ length: rows }, (_, row) =>
    Array.from({ length: cols }, (_, col) => (row === 0 ? col : col === 0 ? row : 0)),
  );
  const at = (row: number, col: number): number => (table[row] as number[])[col] as number;
  for (let row = 1; row < rows; row += 1) {
    for (let col = 1; col < cols; col += 1) {
      const cost = a[row - 1] === b[col - 1] ? 0 : 1;
      let best = Math.min(at(row - 1, col) + 1, at(row, col - 1) + 1, at(row - 1, col - 1) + cost);
      if (row > 1 && col > 1 && a[row - 1] === b[col - 2] && a[row - 2] === b[col - 1]) {
        best = Math.min(best, at(row - 2, col - 2) + 1);
      }
      (table[row] as number[])[col] = best;
    }
  }
  return at(rows - 1, cols - 1);
}

/**
 * Имена перечня, похожие на набранное: не дальше трети длины (но хотя бы одна
 * правка), ближайшие первыми, не больше трёх. Имя, начинающееся с набранного
 * (`stat` → `status`), считается близким независимо от расстояния.
 */
export function suggest(input: string, candidates: readonly string[]): string[] {
  const typed = input.toLowerCase();
  if (typed === '') return [];
  const limit = Math.max(1, Math.floor(Math.max(typed.length, 3) / 3));
  return candidates
    .map((name) => {
      const distance = editDistance(typed, name.toLowerCase());
      const prefixed = typed.length >= 2 && name.toLowerCase().startsWith(typed);
      return { name, distance: prefixed ? Math.min(distance, 1) : distance };
    })
    .filter((entry) => entry.distance <= limit)
    .sort((a, b) => a.distance - b.distance || a.name.localeCompare(b.name))
    .slice(0, 3)
    .map((entry) => entry.name);
}
