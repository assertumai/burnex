import type { ScreenDeclaration } from '../declaration.js';

export const declaration: ScreenDeclaration = {
  id: 'screen-canvas',
  title: 'Canvas',
  /** Без параметров — список досок, с ними — одна доска. */
  params: ['projectKey', 'board'],
};
