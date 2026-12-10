// Debug-only WebGL / MapLibre check: the title reports the outcome.
(function () {
  let done = false;
  function finish(title) {
    if (!done) {
      done = true;
      document.title = title;
    }
  }
  setTimeout(() => finish('MAPS-FAIL timeout'), 15000);
  try {
    const map = new maplibregl.Map({
      container: 'map',
      center: [-0.1, 51.5],
      zoom: 9,
      style: {
        version: 8,
        sources: { spike: { type: 'geojson', data: 'safnet://maps/spike.geojson' } },
        layers: [
          { id: 'land', type: 'background', paint: { 'background-color': '#fafaf8' } },
          { id: 'poly', type: 'fill', source: 'spike', paint: { 'fill-color': '#888888' } },
        ],
      },
    });
    map.on('error', (e) => finish('MAPS-FAIL ' + ((e.error && e.error.message) || 'error')));
    map.on('idle', () => {
      const n = map.querySourceFeatures('spike').length;
      if (n > 0) {
        const webgl2 = map.painter.context.gl instanceof WebGL2RenderingContext;
        finish('MAPS-OK webgl2=' + webgl2 + ' features=' + n);
      }
    });
  } catch (e) {
    finish('MAPS-FAIL ' + e.message);
  }
})();
