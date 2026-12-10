// The SafNet Maps page: the Paper map, one glass drop per place, the list.
// Everything is built with createElement and textContent; the page talks only
// to safnet:.
(function () {
  'use strict';
  const SVG = 'http://www.w3.org/2000/svg';

  function data(id) {
    try {
      return JSON.parse(document.getElementById(id).textContent);
    } catch (e) {
      return null;
    }
  }

  const start = data('safnet-view') || { lon: 0, lat: 20, zoom: 1.5 };
  const places = data('safnet-places') || [];
  const isPrivate = document.body.dataset.private === '1';
  const list = document.getElementById('places');

  function svg(tag, attrs, parent) {
    const el = document.createElementNS(SVG, tag);
    for (const k in attrs) el.setAttribute(k, attrs[k]);
    if (parent) parent.appendChild(el);
    return el;
  }

  // A small glass drop (the mockup's #dot) and, when selected, the drop
  // standing on its point (#pin). CSS shows one of the two.
  function dropElement() {
    const el = document.createElement('div');
    el.className = 'drop';
    const dot = svg('svg', { class: 'dot', viewBox: '-8 -8 16 16', width: 16, height: 16 }, el);
    svg('circle', { r: 5.5, fill: 'url(#dropBody)', stroke: '#111111', 'stroke-width': 1 }, dot);
    svg('circle', { cx: -1.8, cy: -2, r: 1.6, fill: '#ffffff' }, dot);
    const pin = svg('svg', { class: 'pin', viewBox: '-20 -46 40 50', width: 40, height: 50 }, el);
    svg('path', {
      d: 'M0 2 C -3 -8, -15 -16, -15 -28 A 15 15 0 1 1 15 -28 C 15 -16, 3 -8, 0 2 Z',
      fill: 'url(#dropBody)', stroke: '#111111', 'stroke-width': 1.2,
    }, pin);
    svg('ellipse', { cx: -5, cy: -34, rx: 4.5, ry: 3, fill: '#ffffff', opacity: 0.95 }, pin);
    svg('path', {
      d: 'M 6 -18 Q 10 -24 9 -30', stroke: '#ffffff', 'stroke-width': 2,
      fill: 'none', opacity: 0.8, 'stroke-linecap': 'round',
    }, pin);
    return el;
  }

  // Fitting keeps the places clear of the list column.
  function leftPadding(map) {
    const box = map.getContainer().getBoundingClientRect();
    if (!list) return 60;
    const right = list.parentElement.getBoundingClientRect().right - box.left;
    return Math.min(right + 40, box.width / 2);
  }

  const options = {
    container: 'map',
    style: 'safnet://maps/style.json',
    attributionControl: false, // the page shows the credit as plain text
  };
  if (!start.fit) {
    options.center = [start.lon, start.lat];
    options.zoom = start.zoom;
  }
  const map = new maplibregl.Map(options);

  map.on('styleimagemissing', (e) => {
    if (e.id !== 'safnet-dots' || map.hasImage('safnet-dots')) return;
    const r = 2;
    const c = document.createElement('canvas');
    c.width = c.height = 6 * r;
    const g = c.getContext('2d');
    g.fillStyle = '#fafaf8';
    g.fillRect(0, 0, c.width, c.height);
    g.fillStyle = '#bbbbbb';
    g.beginPath();
    g.arc(3 * r, 3 * r, 0.8 * r, 0, 2 * Math.PI);
    g.fill();
    map.addImage('safnet-dots', g.getImageData(0, 0, c.width, c.height), { pixelRatio: r });
  });

  // This jump fires moveend too: the fitted view is saved and put in the
  // address on purpose, so a reload shows the same map.
  if (start.fit) {
    const [w, s, e, n] = start.fit;
    map.fitBounds([[w, s], [e, n]], {
      padding: { top: 60, bottom: 60, right: 60, left: leftPadding(map) },
      maxZoom: 16,
      animate: false,
    });
  }

  // Places: one marker each, one list row each.
  const byId = new Map();
  for (const p of places) {
    const el = dropElement();
    el.title = p.name;
    const marker = new maplibregl.Marker({ element: el }).setLngLat([p.lon, p.lat]).addTo(map);
    el.addEventListener('click', (ev) => {
      ev.stopPropagation();
      select(p.id, true, true);
    });
    const row = list && list.querySelector('button[data-id="' + CSS.escape(p.id) + '"]');
    if (row) row.addEventListener('click', () => select(p.id, true, true));
    byId.set(p.id, { place: p, marker: marker, el: el, row: row });
  }

  function ripple(lngLat) {
    const pt = map.project(lngLat);
    const r = document.createElement('div');
    r.className = 'ripple';
    r.style.left = pt.x + 'px';
    r.style.top = pt.y + 'px';
    for (let i = 0; i < 3; i++) r.appendChild(document.createElement('span'));
    map.getContainer().appendChild(r);
    setTimeout(() => r.remove(), 900);
  }

  // Tell SafNet, which opens (or brings forward) the place's own drop beside
  // this one, from where the drop sits on screen.
  function tell(it) {
    const box = it.el.getBoundingClientRect();
    const p = it.place;
    const q = new URLSearchParams({
      id: p.id,
      name: p.name,
      lat: String(p.lat),
      lon: String(p.lon),
      addr: p.address || '',
      x: String(Math.round(box.left + box.width / 2)),
      y: String(Math.round(box.top + box.height / 2)),
    });
    fetch('safnet://maps/select?' + q.toString()).catch(() => {});
  }

  let selected = null;
  // `send`: the person picked it here (not Show on map from its drop).
  function select(id, ease, send) {
    const it = byId.get(id);
    if (!it) return;
    if (selected) {
      selected.el.classList.remove('selected');
      if (selected.row) selected.row.removeAttribute('aria-pressed');
    }
    selected = it;
    it.el.classList.add('selected');
    if (it.row) {
      it.row.setAttribute('aria-pressed', 'true');
      it.row.scrollIntoView({ block: 'nearest' });
    }
    const at = it.marker.getLngLat();
    const arrive = () => {
      ripple(at);
      if (send) tell(it);
    };
    if (ease && !map.getBounds().contains(at)) {
      // Stop first: stopping a move fires moveend, which must not count.
      map.stop();
      map.once('moveend', arrive);
      map.easeTo({ center: at });
    } else {
      arrive();
    }
  }

  // Remember where the map looks: in the address always, on disk unless private.
  let quiet = null;
  map.on('moveend', () => {
    clearTimeout(quiet);
    quiet = setTimeout(() => {
      const c = map.getCenter().wrap();
      const at = c.lng.toFixed(6) + ',' + c.lat.toFixed(6) + ',' + map.getZoom().toFixed(2);
      try {
        const u = new URL(location.href);
        u.searchParams.set('at', at);
        history.replaceState(history.state, '', u.href);
      } catch (e) {
        // The address stays as it was.
      }
      if (!isPrivate) fetch('safnet://maps/view?at=' + at).catch(() => {});
    }, 1000);
  });

  // Save this region: estimate, ask, save, then show progress in the list.
  const saveBtn = document.getElementById('save');
  if (saveBtn && !isPrivate) {
    const confirmBox = document.getElementById('confirm');
    const confirmText = document.getElementById('confirm-text');
    const yes = document.getElementById('confirm-yes');
    const no = document.getElementById('confirm-no');
    const panel = document.getElementById('saved');
    const rows = document.getElementById('regions');
    const failedSave = "Couldn't save this region.";
    let pending = null;
    let timer = null;

    function bounds() {
      const b = map.getBounds();
      const lat = (v) => Math.max(-85.06, Math.min(85.06, v));
      // A world copy gives longitudes past +-180: shift the view by whole
      // turns so its centre is within them, then clamp.
      const shift = map.getCenter().wrap().lng - map.getCenter().lng;
      const west = b.getWest() + shift;
      const east = b.getEast() + shift;
      return [Math.max(-180, west), lat(b.getSouth()), Math.min(180, east), lat(b.getNorth())]
        .map((v) => v.toFixed(5)).join(',');
    }

    function localDate() {
      const d = new Date();
      const two = (n) => String(n).padStart(2, '0');
      return d.getFullYear() + '-' + two(d.getMonth() + 1) + '-' + two(d.getDate());
    }

    function ask(text, canSave) {
      confirmText.textContent = text;
      yes.hidden = !canSave;
      confirmBox.hidden = false;
      saveBtn.hidden = true;
    }
    function closeAsk() {
      confirmBox.hidden = true;
      saveBtn.hidden = false;
      pending = null;
    }

    saveBtn.addEventListener('click', () => {
      const bbox = bounds();
      fetch('safnet://maps/region/estimate?bbox=' + bbox)
        .then((r) => r.json())
        .then((e) => {
          if (e.too_big) {
            pending = null;
            ask('Zoom in to save a smaller area.', false);
          } else if (!e.text) {
            throw new Error('no estimate');
          } else {
            pending = bbox;
            ask(e.text, true);
          }
        })
        .catch(() => {
          pending = null;
          ask(failedSave, false);
        });
    });
    no.addEventListener('click', closeAsk);
    yes.addEventListener('click', () => {
      const bbox = pending;
      closeAsk();
      if (!bbox) return;
      const q = document.querySelector('input[name=q]');
      let name = q ? q.value.trim() : '';
      if (!name) name = 'Saved ' + localDate();
      const params = new URLSearchParams({ bbox: bbox, name: name });
      fetch('safnet://maps/region/save?' + params.toString())
        .then((r) => {
          if (!r.ok) throw new Error('save refused');
          return refresh();
        })
        .catch(() => {
          ask(failedSave, false);
          return refresh();
        });
    });

    function render(list) {
      rows.textContent = '';
      panel.hidden = list.length === 0;
      for (const g of list) {
        const li = document.createElement('li');
        const nameBtn = document.createElement('button');
        nameBtn.type = 'button';
        nameBtn.className = 'name';
        const b = document.createElement('b');
        b.textContent = g.name;
        const prog = document.createElement('span');
        prog.textContent = g.done + '/' + g.tiles;
        nameBtn.append(b, prog);
        nameBtn.addEventListener('click', () => {
          const [w, s, e, n] = g.bbox;
          map.fitBounds([[w, s], [e, n]], { padding: 40 });
        });
        const x = document.createElement('button');
        x.type = 'button';
        x.className = 'remove';
        x.textContent = '\u00d7';
        x.setAttribute('aria-label', 'Remove ' + g.name);
        x.addEventListener('click', () => {
          fetch('safnet://maps/region/remove?id=' + encodeURIComponent(g.id))
            .then(refresh, refresh);
        });
        li.append(nameBtn, x);
        rows.appendChild(li);
      }
    }

    // Polled once a second only while a download is running.
    let running = false;
    function refresh() {
      clearTimeout(timer);
      return fetch('safnet://maps/region/list')
        .then((r) => r.json())
        .then((d) => {
          render(d.regions || []);
          running = (d.regions || []).some((g) => g.running);
          if (running) timer = setTimeout(refresh, 1000);
        })
        .catch(() => {
          // A failed poll while a download runs is tried again.
          if (running) timer = setTimeout(refresh, 1000);
        });
    }
    refresh();
  }

  window.safnetMaps = {
    show: function (lon, lat, id) {
      const at = [lon, lat];
      const done = () => {
        if (byId.has(id)) select(id, false, false);
        else ripple(at);
      };
      map.stop();
      // Already there: flyTo may not move, and then no moveend comes.
      const here = map.project(at);
      const mid = map.project(map.getCenter());
      if (map.getZoom() >= 16 && Math.hypot(here.x - mid.x, here.y - mid.y) < 1) {
        done();
        return;
      }
      map.once('moveend', done);
      map.flyTo({ center: at, zoom: Math.max(16, map.getZoom()) });
    },
  };
})();
