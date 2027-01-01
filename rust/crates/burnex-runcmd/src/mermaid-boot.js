
var repairMermaidLabels = function repairMermaidLabels(source) {
    return source.replace(/(\b[A-Za-z0-9_-]+)\[([/\\][^\]\n]*)\]/g, (whole, id, label) => {
        const last = label.charAt(label.length - 1);
        if (label.length > 1 && (last === '/' || last === '\\'))
            return whole;
        return `${id}["${label.replace(/"/g, '#quot;')}"]`;
    });
};
(async function () {
  var dark = window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches;
  mermaid.initialize({ startOnLoad: false, securityLevel: 'strict', theme: dark ? 'dark' : 'default' });
  var blocks = Array.prototype.slice.call(document.querySelectorAll('pre.mermaid'));
  for (var i = 0; i < blocks.length; i++) {
    var block = blocks[i];
    try {
      await mermaid.parse(block.textContent);
    } catch (error) {
      // Частая ошибка агентов — подпись `A[/путь]` без кавычек: чиним и пробуем снова.
      var repaired = repairMermaidLabels(block.textContent);
      if (repaired !== block.textContent) {
        try {
          await mermaid.parse(repaired);
          block.textContent = repaired;
          continue;
        } catch (ignored) {}
      }
      block.classList.remove('mermaid');
      var message = document.createElement('p');
      message.className = 'diagram-error';
      message.textContent = 'Диаграмму не удалось отрисовать: ' + String((error && error.message) || error);
      block.after(message);
    }
  }
  await mermaid.run({ querySelector: 'pre.mermaid', suppressErrors: true });
})();
