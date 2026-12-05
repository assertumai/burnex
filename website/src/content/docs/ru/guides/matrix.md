---
title: Матрица
description: Работа, объявленная один раз и исполненная на каждый язык, размер или вариант, — параллельно, у каждого экземпляра своя строка в журнале и своя точка возобновления.
---

Когда одну и ту же работу нужно сделать для каждого языка, размера экрана или варианта, объявите её один раз ключом `matrix`. Движок размножает её в обычные работы ещё до запуска, поэтому всё, что работает для работы, — `needs`, `if`, бюджеты, `burnex status`, `burnex resume --from` — работает и для каждого экземпляра.

## Перевод на каждый язык

```yaml
version: 1
kind: pipeline
name: localize
inputs:
  langs: { type: string, default: "en,ru,de" }
  base: { type: string, default: en }
budget: { cost: $6, wallclock: 1h }
workspace: { mode: worktree }
concurrency: 3

jobs:
  translate:
    matrix:
      lang: ${inputs.langs}                        # "en,ru,de" → translate-en, translate-ru, translate-de
    if: "'${matrix.lang}' != '${inputs.base}'"     # базовый язык переводить не нужно
    workspace: { tree: own }                       # у каждого экземпляра своё дерево → параллельно
    budget: { cost: $1 }
    steps:
      - id: tr
        agent: claude
        prompt: Переведи locales/${inputs.base}.json в locales/${matrix.lang}.json.
        permissions: { mode: acceptEdits }
        timeout: 15m
        expect:
          - file_exists: locales/${matrix.lang}.json
          - changed_only: ["locales/${matrix.lang}.json"]

  check:
    matrix: { lang: [ru, de] }
    needs: ["translate-${matrix.lang}"]            # попарно: check-ru ждёт только translate-ru
    workspace: { tree: own }                       # засеяно от единственной зависимости: видит её перевод
    steps:
      - id: keys
        run: [node, scripts/check-keys.mjs, "${matrix.lang}"]
        timeout: 1m

  report:
    needs: [check]                                 # все экземпляры check
    workspace: { mode: cwd }                       # только отчитывается: файлы деревьев ей не нужны
    steps:
      - id: done
        run: [echo, все языки проверены]
        timeout: 1m
```

`burnex run --input langs=en,ru,de,fr` меняет набор экземпляров; `burnex lint --input …` и `burnex run --dry-run` показывают его до запуска. С `langs=en,fr` линт уже отказывает: `check-ru` называет `translate-ru`, которой больше нет.

## Правила

- **Оси.** `matrix` — карта осей; ось — список или строка через запятую. Несколько осей дают декартово произведение: `{ lang: [en, ru], size: [375, 768] }` — четыре экземпляра, от `build-en-375` до `build-ru-768`. `include`/`exclude` нет — ненужное сочетание пропускает собственный `if` экземпляра.
- **Значения — слаги.** Идентификатор экземпляра — имя работы и значения осей, поэтому значение — строчные латинские буквы, цифры и дефис (`en`, `level-2`, `375`). Держите в оси короткий ключ, а текст выбирайте по нему в шаге.
- **Известно до запуска.** В оси можно использовать входы, но не значения прогона: список, вычисленный работой (`${jobs.*}`, `${steps.*}`), не размножается — его обрабатывает один шаг. Не больше 64 экземпляров на матрицу.
- **`${matrix.<ось>}`** доступна в обвязке работы (`needs`, `if`, `lane`, `display`), в `with` и всюду в теле работы, описанной на месте. В `if` она пишется подстановкой в кавычках: `if: "'${matrix.lang}' != 'ru'"`. Файл работы, подключённый `uses`, получает значение параметром: `with: { lang: "${matrix.lang}" }`.
- **Ссылки на матрицу.** `needs: [translate]` и `context_upstream: [translate]` значат все экземпляры. Выход, статус и данные есть только у экземпляра: пишите `${jobs.translate-ru.output.x}`, а не `${jobs.translate.output.x}` — линт перечислит экземпляры.

## Параллельно или по очереди

Экземпляр подчиняется тем же правилам деревьев, что и работа. Без объявлений экземпляры делят дерево работы и идут **по очереди**, каждый поверх правок предыдущего, — `concurrency` этого не меняет, и линт об этом предупреждает. Параллельно они идут, когда у каждого своё дерево: `workspace: { tree: own }` (как выше, в режиме `worktree` или `copy`) или `workspace.scope: job` у всего пайплайна. Отдельные деревья сами не сливаются: выходы экземпляров следующая работа получает как обычно, а файлы — только слив их в своё дерево шагом `merge_trees: { from: [translate] }` (имя матрицы — все экземпляры); о личном дереве, которое нужно зависящим работам, но которое никто не сливает, предупреждает линт. После прогона результат в checkout приносит `burnex apply`.

## Как это видно

`burnex status` и `burnex runs` показывают экземпляры обычными работами на месте матрицы. В витрине граф работ обводит экземпляры одной матрицы общей рамкой. `burnex resume <прогон> --from translate-ru` переисполняет один экземпляр, `--from translate` — все экземпляры матрицы.

## В справочнике

[Матрица](/burnex/ru/reference/pipeline-format/#матрица-matrix), [выражения](/burnex/ru/reference/pipeline-format/#выражения), [деревья и область](/burnex/ru/reference/pipeline-format/#область-scope-деревья-и-tree). Пример только на скриптах, запускается как есть: [examples/fanout](https://github.com/assertumai/burnex/tree/main/examples/fanout).
