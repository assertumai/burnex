// Ответ участника шага review или discuss по тексту запроса; `undefined` — запрос не от такого шага.
export function panelAnswer(prompt) {
  const words = (text, prefix) => text.match(new RegExp(`${prefix}-[А-ЯЁA-Z0-9-]+`, 'g')) ?? [];
  const analysed = prompt.includes('Прошлая попытка не прошла');
  // Открытые пункты хода: заголовок с id и слова его блока — до следующего заголовка или подписи.
  const items = (section) => {
    const at = prompt.lastIndexOf(section);
    const found = [];
    for (const line of (at === -1 ? '' : prompt.slice(at + section.length)).split('\n')) {
      const head = /^#{3,4} ([A-Za-z0-9_-]+\.\d+)( |$)/.exec(line);
      if (head !== null) found.push({ id: head[1], text: line });
      else if (line.startsWith('## ') || line.startsWith('— ')) {
        if (line.startsWith('## ')) break;
        found.push(undefined);
      } else if (found.length > 0 && found.at(-1) !== undefined) found.at(-1).text += `\n${line}`;
    }
    return found.filter((item) => item !== undefined);
  };
  const round = Number(/ — раунд (\d+)/.exec(prompt)?.[1] ?? 1);
  const marks = (text) => (text.match(/[А-ЯЁ]{2,}(?:-[А-ЯЁ]{2,})*/g) ?? []).join(' ');
  const accepts = (text) => (text.includes('ПОТОМ-ПРИМИ') ? round >= 2 : text.includes('ПРИМИ'));

  if (prompt.includes('Ты — агрегатор ревью')) {
    if (prompt.includes('АГРЕГАТОР-ЕЩЁ') && !analysed) return { answer: { verdict: 5 } };
    return { answer: { verdict: prompt.includes('contested — спор не разрешён') ? 'request_changes' : 'approve', notes: `находок ${words(prompt, 'НАХОДКА').length}` } };
  }
  if (prompt.includes('## Защита на ревью — раунд')) {
    if (prompt.includes('СЛОМАЙ-ЗАЩИТУ')) return { fail: true };
    const open = items(round === 1 ? '## Находки ревьюеров' : '## Ответы ревьюеров');
    return { answer: { text: `довод защиты, раунд ${round}`, responses: open.map((item) => ({ finding: item.id, stance: accepts(item.text) ? 'accept' : 'dispute', text: `довод по ${item.id}`, evidence: null })) } };
  }
  if (prompt.includes('## Защита находок — раунд')) {
    const open = items('## Открытые находки и ответ защитника').filter((item) => !item.text.includes('МОЛЧИ'));
    return {
      answer: {
        text: `ответ ревьюера, раунд ${round}`,
        responses: open.map((item) => {
          const stance = item.text.includes('СНИМИ') ? 'withdraw' : item.text.includes('ПОНИЗЬ') ? 'revise' : 'maintain';
          return { finding: item.id, stance, text: `ответ по ${item.id}: ${marks(item.text.split('\n')[0])}`, severity: stance === 'revise' ? 'minor' : null };
        }),
      },
    };
  }
  if (prompt.includes('Ты — один из независимых ревьюеров')) {
    if (prompt.includes('СОРВИСЬ')) return { fail: true };
    if (prompt.includes('РАЗ-КРИВО') && !analysed) return { answer: { summary: 5 } };
    return { answer: { summary: 'итог ревью', findings: words(prompt, 'НАХОДКА').map((title) => ({ severity: 'major', title, location: null, detail: 'подробность', suggestion: null })) } };
  }

  if (prompt.includes('Ты — агрегатор. Собери итоговый документ')) {
    const agreed = !prompt.includes('contested — спор не разрешён');
    return { answer: { title: 'итог обсуждения', agreed, unresolved: agreed ? [] : [{ decision: 'd1', reason: 'спор не разрешён' }], changed_by_aggregator: [] } };
  }
  if (prompt.includes('## Защита черновика — раунд')) {
    if (prompt.includes('Автор ответил на твои возражения')) {
      const open = items('## Твои возражения и ответ автора').filter((item) => !item.text.includes('МОЛЧИ'));
      return { answer: { text: `ответ участника, раунд ${round}`, responses: open.map((item) => ({ finding: item.id, stance: item.text.includes('СНИМИ') ? 'withdraw' : 'maintain', text: `ответ по ${item.id}: ${marks(item.text.split('\n')[0])}` })) } };
    }
    const open = items(round === 1 ? '## Возражения участников' : '## Ответы участников');
    return {
      answer: {
        text: `довод автора, раунд ${round}`,
        responses: open.map((item) => {
          const accept = accepts(item.text);
          return { finding: item.id, stance: accept ? 'accept' : 'dispute', text: `довод по ${item.id}`, evidence: null, change: accept ? { choice: 'новый выбор', rationale: 'возражение верно' } : null };
        }),
      },
    };
  }
  if (prompt.includes('Возражай против черновика по точкам')) {
    const draft = prompt.slice(prompt.lastIndexOf('## Черновик автора'));
    return {
      answer: {
        summary: 'итог возражений',
        objections: [
          ...words(draft, 'ВОЗРАЖЕНИЕ').map((title) => ({ target: 'd1', weight: 'blocking', title, breaks: 'сломается сборка', alternative: 'выбрать иначе' })),
          ...words(draft, 'ПОЖЕЛАНИЕ').map((title) => ({ target: 'd1', weight: 'preference', title, breaks: null, alternative: null })),
        ],
      },
    };
  }
  if (prompt.includes('Ты — автор. Своих предложений ты не подавал') || prompt.includes('## Прошлый черновик не прошёл проверку')) {
    const fixed = prompt.includes('## Прошлый черновик не прошёл проверку');
    const carried = [...new Set([...words(prompt, 'ВОЗРАЖЕНИЕ'), ...words(prompt, 'ПОЖЕЛАНИЕ')])].join(' ');
    const id = prompt.includes('ЧЕРНОВИК-КРИВО') && !fixed ? 'd2' : 'd1';
    return { answer: { summary: `черновик: ${fixed ? 'исправлен' : carried}`, decisions: [{ id, question: 'как делать', options: [{ by: 'author', summary: 'вариант автора' }], choice: 'выбор автора', rationale: 'так проще' }], diagrams: [], risks: [] } };
  }
  if (prompt.includes('Ты — один из участников, независимо предлагающих подход')) {
    if (prompt.includes('СОРВИСЬ')) return { fail: true };
    return { answer: { summary: 'суть предложения', approach: 'подход участника', decisions: [{ question: 'как делать', choice: 'просто', rationale: 'меньше сущностей' }], risks: ['риск'], diagrams: [] } };
  }
  return undefined;
}
