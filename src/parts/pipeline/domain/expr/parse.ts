import { BurnexError } from '../../../../kernel/errors.js';

/**
 * Язык выражений для `if`.
 *
 * Грамматика закрыта намеренно: обращение к полям, сравнения, принадлежность
 * `in`, `and`, `or`, `not`, литералы, скобки и две встроенные функции —
 * `len(x)` и `contains(где, что)`. Библиотека общего назначения принесла бы
 * арифметику и произвольные вызовы, и первый же пользователь начал бы писать
 * в YAML логику, которой там не место. Ограниченность здесь — свойство
 * продукта, а не экономия усилий: функций ровно столько, сколько нужно, чтобы
 * спросить о списке или строке, не заводя ради этого `run`-шаг.
 */

export type BinaryOperator = 'and' | 'or' | '==' | '!=' | '<' | '<=' | '>' | '>=' | 'in';

/** Встроенные функции и число их аргументов. */
export const EXPRESSION_FUNCTIONS = { len: 1, contains: 2 } as const;
export type ExpressionFunction = keyof typeof EXPRESSION_FUNCTIONS;

function isExpressionFunction(name: string): name is ExpressionFunction {
  return Object.hasOwn(EXPRESSION_FUNCTIONS, name);
}

export type Expr =
  | { readonly kind: 'literal'; readonly value: string | number | boolean }
  | { readonly kind: 'ref'; readonly path: readonly string[] }
  | { readonly kind: 'not'; readonly operand: Expr }
  | { readonly kind: 'call'; readonly name: ExpressionFunction; readonly args: readonly Expr[] }
  | {
      readonly kind: 'binary';
      readonly op: BinaryOperator;
      readonly left: Expr;
      readonly right: Expr;
    };

type Token =
  | { kind: 'ident'; value: string }
  | { kind: 'string'; value: string }
  | { kind: 'number'; value: number }
  | { kind: 'op'; value: string }
  | { kind: 'eof' };

const OPERATOR_CHARS = new Set(['(', ')', ',', '=', '!', '<', '>']);

function tokenize(source: string, at: string | undefined): Token[] {
  const tokens: Token[] = [];
  let index = 0;

  const fail = (message: string): never => {
    throw new BurnexError(`${message} в выражении: ${source}`, at === undefined ? {} : { at });
  };

  while (index < source.length) {
    const char = source[index] as string;

    if (/\s/.test(char)) {
      index += 1;
      continue;
    }

    if (char === '"' || char === "'") {
      const end = source.indexOf(char, index + 1);
      if (end === -1) fail('Незакрытая строка');
      tokens.push({ kind: 'string', value: source.slice(index + 1, end) });
      index = end + 1;
      continue;
    }

    if (/[0-9]/.test(char)) {
      const match = /^[0-9]+(\.[0-9]+)?/.exec(source.slice(index));
      const text = (match as RegExpExecArray)[0];
      tokens.push({ kind: 'number', value: Number(text) });
      index += text.length;
      continue;
    }

    if (/[A-Za-z_]/.test(char)) {
      // Дефис внутри имени — часть идентификатора работы (`qa-fix`, экземпляр
      // матрицы `translate-ru`): арифметики в грамматике нет, и между двумя
      // символами имени минусом он быть не может. Дефис в начале, в конце и
      // отдельно стоящий по-прежнему отклоняется.
      const match = /^[A-Za-z_](?:[A-Za-z0-9_.]|-(?=[A-Za-z0-9_]))*/.exec(source.slice(index));
      const text = (match as RegExpExecArray)[0];
      tokens.push({ kind: 'ident', value: text });
      index += text.length;
      continue;
    }

    if (OPERATOR_CHARS.has(char)) {
      const two = source.slice(index, index + 2);
      if (['==', '!=', '<=', '>='].includes(two)) {
        tokens.push({ kind: 'op', value: two });
        index += 2;
        continue;
      }
      if (char === '=' || char === '!') {
        fail(`Недопустимый оператор ${char}`);
      }
      tokens.push({ kind: 'op', value: char });
      index += 1;
      continue;
    }

    fail(`Недопустимый символ ${char}`);
  }

  tokens.push({ kind: 'eof' });
  return tokens;
}

export function parseExpression(source: string, at?: string): Expr {
  const tokens = tokenize(source, at);
  let position = 0;

  const peek = (): Token => tokens[position] as Token;
  const advance = (): Token => tokens[position++] as Token;

  const fail = (message: string): never => {
    throw new BurnexError(`${message} в выражении: ${source}`, {
      ...(at === undefined ? {} : { at }),
      hint: 'Допустимы обращения к полям, сравнения, in, and, or, not, скобки и функции len(x), contains(где, что)',
    });
  };

  const isKeyword = (token: Token, word: string): boolean =>
    token.kind === 'ident' && token.value === word;

  const parsePrimary = (): Expr => {
    const token = advance();

    if (token.kind === 'op' && token.value === '(') {
      const inner = parseOr();
      const closing = advance();
      if (closing.kind !== 'op' || closing.value !== ')') fail('Ожидалась закрывающая скобка');
      return inner;
    }

    if (token.kind === 'string') return { kind: 'literal', value: token.value };
    if (token.kind === 'number') return { kind: 'literal', value: token.value };

    if (token.kind === 'ident') {
      if (token.value === 'true') return { kind: 'literal', value: true };
      if (token.value === 'false') return { kind: 'literal', value: false };
      const next = peek();
      if (next.kind === 'op' && next.value === '(') return parseCall(token.value);
      return { kind: 'ref', path: token.value.split('.') };
    }

    return fail('Неожиданный конец выражения');
  };

  const parseCall = (name: string): Expr => {
    if (!isExpressionFunction(name)) {
      return fail(`Неизвестная функция ${name}: доступны ${Object.keys(EXPRESSION_FUNCTIONS).join(', ')}`);
    }
    advance();
    const args: Expr[] = [];
    const closesHere = (): boolean => {
      const token = peek();
      return token.kind === 'op' && token.value === ')';
    };
    if (!closesHere()) {
      args.push(parseOr());
      for (let token = peek(); token.kind === 'op' && token.value === ','; token = peek()) {
        advance();
        args.push(parseOr());
      }
    }
    const closing = advance();
    if (closing.kind !== 'op' || closing.value !== ')') fail(`Ожидалась закрывающая скобка вызова ${name}`);
    const arity = EXPRESSION_FUNCTIONS[name];
    if (args.length !== arity) {
      fail(`Функция ${name} принимает ${arity === 1 ? 'один аргумент' : `${arity} аргумента`}, передано ${args.length}`);
    }
    return { kind: 'call', name, args };
  };

  const parseNot = (): Expr => {
    if (isKeyword(peek(), 'not')) {
      advance();
      return { kind: 'not', operand: parseNot() };
    }
    return parsePrimary();
  };

  const parseComparison = (): Expr => {
    const left = parseNot();
    const token = peek();
    if (token.kind === 'op' && ['==', '!=', '<', '<=', '>', '>='].includes(token.value)) {
      advance();
      return {
        kind: 'binary',
        op: token.value as BinaryOperator,
        left,
        right: parseNot(),
      };
    }
    if (isKeyword(token, 'in')) {
      advance();
      return { kind: 'binary', op: 'in', left, right: parseNot() };
    }
    return left;
  };

  const parseAnd = (): Expr => {
    let left = parseComparison();
    while (isKeyword(peek(), 'and')) {
      advance();
      left = { kind: 'binary', op: 'and', left, right: parseComparison() };
    }
    return left;
  };

  function parseOr(): Expr {
    let left = parseAnd();
    while (isKeyword(peek(), 'or')) {
      advance();
      left = { kind: 'binary', op: 'or', left, right: parseAnd() };
    }
    return left;
  }

  const result = parseOr();
  if (peek().kind !== 'eof') fail('Лишние символы после выражения');
  return result;
}

/** Все обращения к полям в выражении — для проверки на этапе линта. */
export function references(expr: Expr): Array<readonly string[]> {
  switch (expr.kind) {
    case 'ref':
      return [expr.path];
    case 'not':
      return references(expr.operand);
    case 'binary':
      return [...references(expr.left), ...references(expr.right)];
    case 'call':
      return expr.args.flatMap(references);
    case 'literal':
      return [];
  }
}

function lookup(scope: Readonly<Record<string, unknown>>, path: readonly string[]): unknown {
  let cursor: unknown = scope;
  for (const segment of path) {
    if (typeof cursor !== 'object' || cursor === null) return undefined;
    cursor = (cursor as Record<string, unknown>)[segment];
  }
  return cursor;
}

/**
 * Неопределённое значение ложно, а сравнение с ним не выполняется. Это прямо
 * следует из правила про выход упавшей работы: обращение к нему делает условие
 * ложным, а не роняет прогон.
 */
export function evaluate(expr: Expr, scope: Readonly<Record<string, unknown>>): boolean {
  return truthy(evaluateValue(expr, scope));
}

function truthy(value: unknown): boolean {
  if (value === undefined || value === null) return false;
  if (typeof value === 'boolean') return value;
  if (typeof value === 'number') return value !== 0;
  if (typeof value === 'string') return value !== '';
  if (Array.isArray(value)) return value.length > 0;
  return true;
}

function evaluateValue(expr: Expr, scope: Readonly<Record<string, unknown>>): unknown {
  switch (expr.kind) {
    case 'literal':
      return expr.value;

    case 'ref':
      return lookup(scope, expr.path);

    case 'not':
      return !truthy(evaluateValue(expr.operand, scope));

    case 'call': {
      const [first, second] = expr.args.map((arg) => evaluateValue(arg, scope));
      return expr.name === 'len' ? lengthOf(first) : includes(first, second);
    }

    case 'binary': {
      if (expr.op === 'and') {
        return truthy(evaluateValue(expr.left, scope)) && truthy(evaluateValue(expr.right, scope));
      }
      if (expr.op === 'or') {
        return truthy(evaluateValue(expr.left, scope)) || truthy(evaluateValue(expr.right, scope));
      }

      const left = evaluateValue(expr.left, scope);
      const right = evaluateValue(expr.right, scope);

      if (expr.op === 'in') return includes(right, left);
      if (expr.op === '==') return equals(left, right);
      if (expr.op === '!=') return !equals(left, right);

      if (typeof left !== 'number' || typeof right !== 'number') return false;
      if (expr.op === '<') return left < right;
      if (expr.op === '<=') return left <= right;
      if (expr.op === '>') return left > right;
      return left >= right;
    }
  }
}

function equals(left: unknown, right: unknown): boolean {
  if (Array.isArray(left) && Array.isArray(right)) {
    return left.length === right.length && left.every((item, index) => equals(item, right[index]));
  }
  return left === right;
}

/**
 * Длина списка, строки или числа ключей объекта. У прочих значений длины нет —
 * результат неопределён, и сравнение с ним, как с любым неопределённым
 * значением, не выполняется.
 */
function lengthOf(value: unknown): number | undefined {
  if (typeof value === 'string' || Array.isArray(value)) return value.length;
  if (typeof value === 'object' && value !== null) return Object.keys(value).length;
  return undefined;
}

/**
 * Принадлежность: элемент списка (сравнением `==`) либо подстрока строки.
 * Подстрока — правило Python и большинства языков выражений CI; для входа,
 * перечисляющего значения через запятую, это значит, что `'ru' in "en,ru-RU"`
 * истинно. Где нужна точность, значение сравнивается целиком либо список
 * приходит выходом работы, а не строкой.
 */
function includes(haystack: unknown, needle: unknown): boolean {
  if (Array.isArray(haystack)) return haystack.some((item) => equals(item, needle));
  if (typeof haystack === 'string') {
    return (typeof needle === 'string' || typeof needle === 'number') && haystack.includes(String(needle));
  }
  return false;
}
