import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { DIALOG_CONTENT_SELECTOR, rememberFocusReturn, restoreFocusReturn } from '../src/ui/focusReturn';

/**
 * Возврат фокуса после закрытия диалога (`ui-components`, `DialogContent`):
 * диалог запуска, окно подтверждения и палитра открываются состоянием, а не
 * `DialogTrigger`, и фокус после закрытия обязан вернуться на то, что их
 * открыло. Браузера у тестов витрины нет — элементы здесь поддельные, с теми
 * же `focus`, `isConnected` и `closest`, которые читает модуль.
 */

class FakeElement {
  focused = 0;
  isConnected = true;
  constructor(
    readonly name: string,
    readonly dialog: object | null = null,
  ) {}
  focus(): void {
    this.focused += 1;
  }
  closest(selector: string): unknown {
    return selector === DIALOG_CONTENT_SELECTOR ? this.dialog : null;
  }
}

const BODY = new FakeElement('body');

/** Открыть диалог из `opener`, закрыть его и сказать, вернулся ли фокус. */
function openAndClose(dialog: object, opener: unknown): boolean {
  rememberFocusReturn(dialog, opener, BODY);
  return restoreFocusReturn(dialog);
}

describe('ui-components: фокус после закрытия диалога', () => {
  it('диалог запуска: фокус возвращается на кнопку «New run»', () => {
    const newRun = new FakeElement('New run');
    assert.equal(openAndClose({}, newRun), true);
    assert.equal(newRun.focused, 1);
  });

  it('окно подтверждения: фокус возвращается на «Cancel run», даже когда диалог сам ставит фокус на отмену', () => {
    const cancel = new FakeElement('Cancel run');
    const confirm = {};
    rememberFocusReturn(confirm, cancel, BODY);
    // Сам диалог переносит фокус внутрь — запомненный адрес от этого не меняется.
    assert.equal(restoreFocusReturn(confirm), true);
    assert.equal(cancel.focused, 1);
  });

  it('палитра: фокус возвращается на кнопку поиска; повторное закрытие ничего не трогает', () => {
    const search = new FakeElement('Search');
    const palette = {};
    assert.equal(openAndClose(palette, search), true);
    assert.equal(restoreFocusReturn(palette), false);
    assert.equal(search.focused, 1);
  });

  it('диалог, открытый из палитры, возвращает фокус туда, откуда открыли палитру', () => {
    const search = new FakeElement('Search');
    const palette = {};
    rememberFocusReturn(palette, search, BODY);
    const paletteInput = new FakeElement('palette input', palette);
    const launch = {};
    rememberFocusReturn(launch, paletteInput, BODY);
    // Палитра закрылась и вернула фокус; её поле ушло из документа.
    restoreFocusReturn(palette);
    paletteInput.isConnected = false;
    assert.equal(restoreFocusReturn(launch), true);
    assert.equal(search.focused, 2);
    assert.equal(paletteInput.focused, 0);
  });

  it('палитра ушла из документа раньше, чем открылся следующий диалог, — адрес берётся у неё', () => {
    const search = new FakeElement('Search');
    const palette = { isConnected: true };
    rememberFocusReturn(palette, search, BODY);
    // Тот же коммит: палитра снята, фокус упал на body, открывается запуск.
    palette.isConnected = false;
    const launch = {};
    rememberFocusReturn(launch, BODY, BODY);
    restoreFocusReturn(palette);
    assert.equal(restoreFocusReturn(launch), true);
    assert.equal(search.focused, 2);
  });

  it('открывший элемент ушёл из документа — фокус не трогается', () => {
    const row = new FakeElement('row');
    const dialog = {};
    rememberFocusReturn(dialog, row, BODY);
    row.isConnected = false;
    assert.equal(restoreFocusReturn(dialog), false);
    assert.equal(row.focused, 0);
  });

  it('открыт без фокуса (на body или сочетанием клавиш) — возвращать некуда', () => {
    const dialog = {};
    assert.equal(rememberFocusReturn(dialog, BODY, BODY), undefined);
    assert.equal(restoreFocusReturn(dialog), false);
    assert.equal(rememberFocusReturn(dialog, null, BODY), undefined);
    assert.equal(BODY.focused, 0);
  });
});
