/**
 * Разбиение потока процесса на строки с пределом длины одной строки.
 *
 * Поток агентского CLI — записи по одной на строку, и хвост без перевода
 * строки ждёт продолжения. Без предела вывод, в котором перевода строки нет
 * вовсе, копился бы в памяти, пока процесс жив. За пределом отбрасывается
 * начало строки, а не конец: поток читается дальше как ни в чём не бывало, и
 * от слишком длинной строки остаётся её хвост — вместе с числом выброшенных
 * символов, чтобы получатель знал, что строка неполна. Предел держит хвост,
 * ждущий продолжения: кусок, закрывший строку, дописывается к нему целиком —
 * он уже в памяти, и резать его незачем.
 */

/**
 * Предел длины строки. Запись потока с результатом инструмента (прочитанный
 * файл, картинка в base64) законно занимает мегабайты; предел стоит выше
 * любой из них и ниже того, что повредило бы процессу движка.
 */
export const MAX_LINE_CHARS = 16 * 1024 * 1024;

export interface LineBuffer {
  push(chunk: string): void;
  /** Отдать хвост без перевода строки, если он не пуст. */
  flush(): void;
}

export function createLineBuffer(
  /** `dropped` — сколько символов начала строки выброшено пределом; у целой строки — ноль. */
  onLine: (line: string, dropped: number) => void,
  limit: number = MAX_LINE_CHARS,
): LineBuffer {
  let carry = '';
  let dropped = 0;

  const emit = (line: string): void => {
    const lost = dropped;
    dropped = 0;
    onLine(line, lost);
  };

  return {
    push(chunk) {
      carry += chunk;
      if (carry.includes('\n')) {
        const lines = carry.split('\n');
        carry = lines.pop() ?? '';
        for (const line of lines) emit(line);
      }
      if (carry.length > limit) {
        dropped += carry.length - limit;
        carry = carry.slice(-limit);
      }
    },
    flush() {
      if (carry.trim() === '') return;
      const rest = carry;
      carry = '';
      emit(rest);
    },
  };
}

/** Чем обрезанная строка называется в журнале: её конец, а не мегабайты целиком. */
export function describeTruncatedLine(line: string, dropped: number): string {
  return `[строка потока длиннее предела: отброшено ${dropped} символов начала] …${line.slice(-200)}`;
}
