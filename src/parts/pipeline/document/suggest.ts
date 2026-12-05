/**
 * Подсказка «возможно, имелось в виду»: ближайшее из допустимых имён.
 *
 * Расстояние — правки Дамерау — Левенштейна (вставка, удаление, замена и
 * перестановка соседних букв): опечатка в ключе почти всегда одна из них.
 * Регистр и разделитель слов не считаются — `maxIterations` и
 * `max-iterations` называют `max_iterations` без единой правки.
 */

function normalize(name: string): string {
  return name.toLowerCase().replace(/[-_]/g, '');
}

function distance(left: string, right: string): number {
  const rows = left.length + 1;
  const columns = right.length + 1;
  const table: number[][] = Array.from({ length: rows }, (_, row) =>
    Array.from({ length: columns }, (_, column) => (row === 0 ? column : column === 0 ? row : 0)),
  );
  const at = (row: number, column: number): number => (table[row] as number[])[column] as number;

  for (let row = 1; row < rows; row += 1) {
    for (let column = 1; column < columns; column += 1) {
      const cost = left[row - 1] === right[column - 1] ? 0 : 1;
      let best = Math.min(at(row - 1, column) + 1, at(row, column - 1) + 1, at(row - 1, column - 1) + cost);
      if (row > 1 && column > 1 && left[row - 1] === right[column - 2] && left[row - 2] === right[column - 1]) {
        best = Math.min(best, at(row - 2, column - 2) + 1);
      }
      (table[row] as number[])[column] = best;
    }
  }
  return at(rows - 1, columns - 1);
}

/**
 * Ближайшее к `name` имя из `candidates` либо ничего, если ни одно не похоже.
 * Порог — треть длины имени, но не меньше одной правки: `neds` находит
 * `needs`, а `matrix` не находит ничего и молчит, вместо того чтобы советовать
 * случайный ключ.
 */
export function closestName(name: string, candidates: Iterable<string>): string | undefined {
  const wanted = normalize(name);
  if (wanted === '') return undefined;
  let best: { readonly name: string; readonly distance: number } | undefined;
  for (const candidate of candidates) {
    if (candidate === name) continue;
    const found = distance(wanted, normalize(candidate));
    if (best === undefined || found < best.distance) best = { name: candidate, distance: found };
  }
  if (best === undefined) return undefined;
  const limit = Math.max(1, Math.floor(Math.max(wanted.length, normalize(best.name).length) / 3));
  return best.distance <= limit ? best.name : undefined;
}

/** Хвост сообщения с подсказкой — одной формулировкой во всех диагностиках. */
export function didYouMean(name: string, candidates: Iterable<string>): string | undefined {
  const closest = closestName(name, candidates);
  return closest === undefined ? undefined : `Возможно, имелось в виду «${closest}»`;
}
