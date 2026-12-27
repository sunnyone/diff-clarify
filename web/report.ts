/// <reference types="vite/client" />
import './report.css';

const tools = document.querySelector<HTMLElement>('.tools');
const query = document.querySelector<HTMLInputElement>('#q');
const only = document.querySelector<HTMLInputElement>('#only');
const expand = document.querySelector<HTMLButtonElement>('#expand');
const nav = document.querySelector<HTMLElement>('nav');
const panel = document.querySelector<HTMLElement>('.impact-panel');
const links = Array.from(document.querySelectorAll<HTMLAnchorElement>('nav a[data-change]'));
const headings = Array.from(document.querySelectorAll<HTMLElement>('main [data-change-heading]'));
const impacts = new Map(Array.from(document.querySelectorAll<HTMLElement>('.impact-card'))
  .map(card => [card.id, card] as const));
const wide = matchMedia('screen and (min-width: 1200px)');
let current: HTMLElement | undefined;
let activeLink: HTMLAnchorElement | undefined;
let queued = false;
let pointerInside = false;
let expanded = false;

function show(heading: HTMLElement | undefined) {
  const wanted = heading && impacts.get(heading.dataset.impact ?? '');
  if (wanted !== current) {
    current = wanted;
    if (panel) panel.scrollTop = 0;
  }
  for (const card of impacts.values()) card.classList.toggle('active', card === wanted);
  const next = heading && links.find(link => link.dataset.change === heading.id);
  if (next !== activeLink) {
    activeLink?.removeAttribute('aria-current');
    next?.setAttribute('aria-current', 'location');
    activeLink = next;
    if (next && nav && getComputedStyle(nav).position === 'sticky' && next.getClientRects().length) {
      const view = nav.getBoundingClientRect();
      const item = next.getBoundingClientRect();
      if (item.top < view.top || item.bottom > view.bottom) nav.scrollTop += item.top - view.top - 60;
    }
  }
}

function update() {
  queued = false;
  if (pointerInside || panel?.contains(document.activeElement)) return;
  let low = 0;
  let high = headings.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (headings[mid].getBoundingClientRect().top <= 105) low = mid + 1;
    else high = mid;
  }
  show(headings[Math.max(0, low - 1)]);
}

function schedule() {
  if (queued) return;
  queued = true;
  requestAnimationFrame(update);
}

function filter() {
  const term = query?.value.trim().toLocaleLowerCase() ?? '';
  const required = !!only?.checked;
  const matches = new Set(links.filter(link =>
    link.textContent.toLocaleLowerCase().includes(term) && (!required || Number(link.dataset.unmodified) > 0)));
  for (const link of links) {
    const row = link.closest<HTMLElement>('li');
    if (row && !row.classList.contains('group')) row.hidden = !matches.has(link);
  }
  const groups = Array.from(nav?.querySelectorAll<HTMLElement>('li.group') ?? []);
  for (const group of groups.reverse()) {
    const descendants = group.querySelectorAll<HTMLAnchorElement>('a[data-change]');
    group.hidden = (!!term || required) && !Array.from(descendants).some(link => matches.has(link));
  }
}

function selectHash() {
  let id: string;
  try { id = decodeURIComponent(location.hash.slice(1)); } catch { return; }
  const item = document.getElementById(id);
  const impact = item?.closest<HTMLElement>('.impact-card');
  if (impact && wide.matches && panel && !expanded) {
    show(headings.find(heading => heading.dataset.impact === impact.id));
    impact.focus({ preventScroll: true });
    panel.scrollTop = 0;
  } else if (item?.hasAttribute('data-change-heading')) {
    show(item);
  }
}

if (tools) tools.hidden = false;
if (headings.length && panel) {
  document.documentElement.classList.add('interactive');
  panel.addEventListener('pointerenter', () => { pointerInside = true; });
  panel.addEventListener('pointerleave', () => { pointerInside = false; schedule(); });
  panel.addEventListener('focusout', event => {
    if (!panel.contains(event.relatedTarget as Node | null)) schedule();
  });
  document.addEventListener('click', event => {
    const target = (event.target as Element).closest<HTMLAnchorElement>('a[data-impact-link]');
    if (!target || !wide.matches || expanded || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const heading = document.getElementById(target.dataset.impactLink ?? '');
    if (heading) {
      event.preventDefault();
      if (location.hash !== target.hash) history.pushState(null, '', target.hash);
      selectHash();
    }
  });
  addEventListener('hashchange', selectHash);
  addEventListener('popstate', selectHash);
  addEventListener('scroll', schedule, { passive: true });
  addEventListener('resize', schedule);
  update();
  selectHash();
}
query?.addEventListener('input', filter);
only?.addEventListener('change', filter);
expand?.addEventListener('click', () => {
  expanded = !expanded;
  document.documentElement.classList.toggle('show-all', expanded);
  document.querySelectorAll<HTMLDetailsElement>('aside details').forEach(details => { details.open = expanded; });
  expand.textContent = expanded ? 'Collapse all' : 'Expand all';
});
