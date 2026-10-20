// jsdom не реализует canvas 2D. Эквалайзер сам проверяет отсутствие контекста,
// поэтому тестам достаточно молчаливого null вместо ошибки jsdom в stderr.
HTMLCanvasElement.prototype.getContext = (() =>
  null) as typeof HTMLCanvasElement.prototype.getContext;
