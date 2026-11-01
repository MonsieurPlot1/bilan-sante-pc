// Ce que la page doit faire elle-même, image par image : l'anneau du score, le défilement doux à la molette, le verre de
// la barre du haut, les infobulles, les textes coupés au milieu et les fondus. Tout le reste est écrit en Rust (src/ui).
window.Bilan = (() => {
  const css = nom => getComputedStyle(document.documentElement).getPropertyValue(nom).trim();
  const sortie = t => 1 - Math.pow(1 - t, 3); // même courbe que les transitions (OutCubic)

  // --- Anneau du score, comme les anneaux d'activité d'Apple : il s'éclaire vers son départ, juste avant midi. ---
  const anneau = { note: null, valeur: 0, niveau: 'gris', vide: '–', demande: 0 };

  function dessiner() {
    const toile = document.getElementById('jauge');
    if (!toile) return;
    const ratio = devicePixelRatio || 1, cote = 176, epaisseur = 15;
    const pixels = Math.round(cote * ratio);
    if (toile.width !== pixels) { toile.width = toile.height = pixels; }
    anneau.ratio = ratio;
    const c = toile.getContext('2d');
    c.setTransform(ratio, 0, 0, ratio, 0, 0);
    c.clearRect(0, 0, cote, cote);
    const milieu = cote / 2, rayon = cote / 2 - (epaisseur / 2 + 6);
    const couleur = css('--vif-' + anneau.niveau) || css('--vif-gris');
    c.lineCap = 'round';
    c.lineWidth = epaisseur;
    c.strokeStyle = anneau.note === null ? css('--rempli') : couleur + Number(css('--piste-score')).toString(16).padStart(2, '0');
    c.beginPath(); c.arc(milieu, milieu, rayon, 0, Math.PI * 2); c.stroke();
    if (anneau.valeur > 0) {
      const part = anneau.valeur / 100, debut = -Math.PI / 2, fin = debut + Math.PI * 2 * part;
      c.lineWidth = epaisseur + 8;
      c.strokeStyle = couleur + '28'; // halo léger
      c.beginPath(); c.arc(milieu, milieu, rayon, debut, fin); c.stroke();
      const degrade = c.createConicGradient(-95 * Math.PI / 180, milieu, milieu);
      const v = parseInt(couleur.slice(1), 16), clair = x => Math.round(255 * .28 + x * .72);
      degrade.addColorStop(0, `rgb(${clair(v >> 16)},${clair((v >> 8) & 255)},${clair(v & 255)})`);
      degrade.addColorStop(Math.min(1, .014 + part), couleur);
      degrade.addColorStop(1, couleur);
      c.lineWidth = epaisseur;
      c.strokeStyle = degrade;
      c.beginPath(); c.arc(milieu, milieu, rayon, debut, fin); c.stroke();
    }
    c.textAlign = 'center'; c.textBaseline = 'middle';
    c.fillStyle = css('--texte');
    c.font = '700 36pt "Segoe UI Variable Display", "Segoe UI"';
    c.fillText(anneau.note === null ? anneau.vide : String(Math.round(anneau.valeur)), milieu, milieu - 10);
    c.fillStyle = css('--texte-3');
    c.font = '9pt "Segoe UI Variable Text", "Segoe UI"';
    c.fillText('sur 100', milieu, milieu + 28);
  }

  function jauge(note, niveau, animer) {
    anneau.note = note; anneau.niveau = niveau; anneau.vide = '?';
    const toile = document.getElementById('jauge');
    if (toile) toile.setAttribute('aria-label', note === null ? 'Score : analyse incomplète' : `Score : ${note} sur 100`);
    const numero = ++anneau.demande;
    if (note === null || !animer) { anneau.valeur = note || 0; dessiner(); return; }
    const depart = anneau.valeur, debut = performance.now(); // on voit le score monter ou descendre
    const avancer = maintenant => {
      if (numero !== anneau.demande) return;
      const t = Math.min(1, (maintenant - debut) / 900);
      anneau.valeur = depart + (note - depart) * sortie(t);
      dessiner();
      if (t < 1) requestAnimationFrame(avancer);
    };
    requestAnimationFrame(avancer);
  }

  // --- Fondus : l'ancienne image s'efface sur la nouvelle ---
  function fondu(duree, changer) {
    document.documentElement.style.setProperty('--duree-fondu', duree + 'ms');
    if (document.startViewTransition) document.startViewTransition(changer); else changer();
  }
  function mode(clair) {
    fondu(300, () => { document.documentElement.dataset.theme = clair ? 'clair' : 'sombre'; dessiner(); placerSegments(); });
  }
  function onglet(numero) {
    fondu(180, () => { document.documentElement.dataset.onglet = numero; suivreBarre(); });
  }

  // --- Défilement : la molette fait glisser la page au lieu de la faire sauter, même si Windows coupe ses animations ---
  const glissements = new WeakMap();
  function zoneDefilante(element, sens) {
    for (let e = element; e && e !== document.body; e = e.parentElement) {
      const o = getComputedStyle(e).overflowY;
      if ((o === 'auto' || o === 'scroll') && e.scrollHeight > e.clientHeight
          && (sens < 0 ? e.scrollTop > 0 : e.scrollTop + e.clientHeight < e.scrollHeight - 1)) return e;
    }
    return null;
  }
  addEventListener('wheel', e => {
    if (e.ctrlKey) { e.preventDefault(); return; } // pas de zoom
    if (e.deltaMode !== 0 || e.wheelDeltaY === 0 || e.wheelDeltaY % 120 !== 0) return; // pavé tactile : rien ne change
    const zone = zoneDefilante(e.target, -e.wheelDeltaY);
    if (!zone) return;
    e.preventDefault();
    const crans = e.wheelDeltaY / 120, pas = 60; // même distance par cran que d'habitude
    const en_cours = glissements.get(zone);
    const depart = en_cours ? en_cours.cible : zone.scrollTop; // plusieurs crans rapides s'ajoutent
    const g = { cible: Math.max(0, Math.min(zone.scrollHeight - zone.clientHeight, depart - crans * pas)), debut: performance.now(), de: zone.scrollTop };
    glissements.set(zone, g);
    const avancer = maintenant => {
      if (glissements.get(zone) !== g) return;
      const t = Math.min(1, (maintenant - g.debut) / 220);
      zone.scrollTop = g.de + (g.cible - g.de) * sortie(t);
      if (t < 1) requestAnimationFrame(avancer); else glissements.delete(zone);
    };
    requestAnimationFrame(avancer);
  }, { passive: false });

  // --- Verre de la barre du haut : il apparaît en douceur sur les premiers pixels défilés ---
  let verreActuel = -1;
  function suivreBarre() {
    const barre = document.querySelector('.barre');
    const zone = document.querySelector(`.onglet-${document.documentElement.dataset.onglet}`);
    if (!barre || !zone) return;
    const verre = Math.min(1, zone.scrollTop / 16);
    if (verre === verreActuel) return; // plus bas dans la page, rien ne change : rien à recalculer à chaque image
    verreActuel = verre;
    barre.style.setProperty('--verre', verre);
    barre.classList.toggle('en-verre', verre > 0); // page en haut : pas de flou à calculer
  }
  addEventListener('scroll', e => { if (e.target.classList && e.target.classList.contains('onglet')) suivreBarre(); }, true);

  // --- Pastille des sélecteurs à segments ---
  function placerSegments() {
    document.querySelectorAll('.segmente').forEach(s => {
      const actif = s.querySelector('.segment.actif');
      if (!actif || !actif.offsetWidth) return;
      s.style.setProperty('--x', actif.offsetLeft + 'px');
      s.style.setProperty('--l', actif.offsetWidth + 'px');
    });
  }

  // --- Textes coupés au milieu (« C:\Users\…\app.exe »), recalculés seulement quand la largeur change ---
  const mesure = document.createElement('canvas').getContext('2d');
  function couperTout(elements) {
    // Toutes les mesures d'abord, tous les textes ensuite : alterner les deux referait la mise en page à chaque ligne.
    const aFaire = [];
    elements.forEach(e => {
      const largeur = e.clientWidth;
      if (e._largeur === largeur && e._texte === e.dataset.coupe) return;
      const style = getComputedStyle(e);
      aFaire.push([e, largeur, `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`]);
    });
    aFaire.forEach(([e, largeur, police]) => couper(e, largeur, police));
  }
  function couper(e, largeur, police) {
    const texte = e.dataset.coupe;
    e._largeur = largeur; e._texte = texte;
    if (!largeur) { e.textContent = texte; return; } // pas encore de place : il sera recoupé quand il en aura
    mesure.font = police;
    if (mesure.measureText(texte).width <= largeur) { e.textContent = texte; e.removeAttribute('data-complet'); return; }
    let bas = 0, haut = texte.length;
    const essai = n => texte.slice(0, Math.ceil(n / 2)) + '…' + texte.slice(texte.length - Math.floor(n / 2));
    while (bas < haut) {
      const n = Math.ceil((bas + haut) / 2);
      if (mesure.measureText(essai(n)).width <= largeur) bas = n; else haut = n - 1;
    }
    e.textContent = essai(bas);
    e.dataset.complet = '1'; // coupé : le texte complet apparaît au survol
  }
  const taille = new ResizeObserver(entrees => {
    const textes = entrees.map(entree => entree.target).filter(e => e.dataset.coupe !== undefined);
    couperTout(textes);
    if (textes.length < entrees.length) placerSegments();
  });
  function ranger() {
    const textes = [...document.querySelectorAll('[data-coupe]')];
    textes.forEach(e => { if (!e._suivi) { e._suivi = true; taille.observe(e); } });
    couperTout(textes);
    document.querySelectorAll('.segmente').forEach(s => { if (!s._suivi) { s._suivi = true; taille.observe(s); } });
    placerSegments();
    const toile = document.getElementById('jauge');
    if (toile && !toile._dessinee) { toile._dessinee = true; dessiner(); }
  }

  // --- Infobulles : seulement sur demande de la page (data-bulle) ou pour un texte coupé ---
  const bulle = { element: null, minuterie: 0, fin: 0, cible: null };
  function montrer(cible, x, y) {
    const b = bulle.element;
    const complet = cible.dataset.complet !== undefined;
    b.textContent = complet ? cible.dataset.coupe : cible.dataset.bulle;
    b.className = complet ? 'complet' : '';
    b.style.display = 'block';
    b.style.font = complet ? getComputedStyle(cible).font : '';
    const hauteur = b.offsetHeight, largeur = b.offsetWidth;
    let gauche, haut;
    if (complet) { // par-dessus le texte coupé qu'elle complète
      const r = cible.getBoundingClientRect();
      gauche = r.left - 8; haut = r.top + r.height / 2 - hauteur / 2;
    } else { // centrée sous le pointeur, ou au-dessus s'il n'y a pas la place
      gauche = x - largeur / 2; haut = y + 22;
      if (haut + hauteur > innerHeight - 4) haut = y - 10 - hauteur;
    }
    b.style.left = Math.max(4, Math.min(innerWidth - largeur - 4, gauche)) + 'px';
    b.style.top = Math.max(4, Math.min(innerHeight - hauteur - 4, haut)) + 'px';
    requestAnimationFrame(() => b.classList.add('visible'));
    clearTimeout(bulle.fin);
    bulle.fin = setTimeout(cacher, 10000); // elle s'efface seule, comme celle de Windows
  }
  function cacher() {
    clearTimeout(bulle.minuterie); clearTimeout(bulle.fin);
    bulle.cible = null;
    if (bulle.element) { bulle.element.classList.remove('visible'); bulle.element.style.display = 'none'; }
  }
  addEventListener('mousemove', e => {
    if (!bulle.element) return;
    const cible = e.target.closest ? e.target.closest('[data-bulle], [data-complet]') : null;
    if (cible !== bulle.cible) {
      cacher();
      bulle.cible = cible;
      if (cible) bulle.minuterie = setTimeout(() => montrer(cible, e.clientX, e.clientY), cible.dataset.immediat ? 0 : 700);
    } else if (cible && cible.dataset.immediat && bulle.element.style.display === 'block') {
      montrer(cible, e.clientX, e.clientY); // sur le graphique, elle suit le pointeur
    }
  });
  ['mousedown', 'keydown', 'blur'].forEach(nom => addEventListener(nom, cacher, true));
  addEventListener('wheel', cacher, { capture: true, passive: true });
  document.addEventListener('mouseleave', cacher);

  // Pas de raccourcis de navigateur dans une application (recharger, imprimer, chercher, zoom).
  addEventListener('keydown', e => {
    if (e.key === 'F5' || e.key === 'F3' || e.key === 'F7' || (e.key === 'F12')
        || (e.ctrlKey && ['r', 'p', 'f', 'g', 'j', 'u', 's', '+', '-', '=', '0'].includes(e.key.toLowerCase()))) e.preventDefault();
  });

  // Fenêtre passée sur un écran d'une autre échelle (125 %, 100 %…) : l'anneau se redessine, sinon il devient flou.
  addEventListener('resize', () => { if (devicePixelRatio !== anneau.ratio) dessiner(); });

  addEventListener('DOMContentLoaded', () => {
    bulle.element = document.createElement('div');
    bulle.element.id = 'infobulle';
    bulle.element.setAttribute('role', 'tooltip');
    document.body.appendChild(bulle.element);
    new MutationObserver(ranger).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['class', 'data-coupe'] });
    ranger(); dessiner();
  });

  return { jauge, mode, onglet };
})();
