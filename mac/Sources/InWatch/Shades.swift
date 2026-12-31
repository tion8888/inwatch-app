/// Gives the colors of a message the look of the window, light or dark, and keeps every text readable on what is behind it.
///
/// Mail is written for white paper. The script measures the colors a message has there and works out new ones: light areas become
/// dark, dark text becomes light, and colors that work on both stay. Then it checks each text against its background, also in light
/// mode, and moves its lightness until the contrast is at least 4.5 to 1.
///
/// The new colors are in a style sheet of the app. The message gets nothing but numbers that point into it, so its own colors are
/// still there for copying, for sending and for when the window changes its look.
enum Shades {
    /// Pages without this mark, such as those for the printer, keep their colors.
    static func mark(pictures: Bool, editing: Bool = false) -> String {
        "<meta name=\"inwatch-shades\" content=\"\(pictures ? "pictures" : "") \(editing ? "editing" : "")\" data-colors=\"\(colors)\">"
    }
    /// The paper of the window in light and in dark, and its text in dark.
    static var colors: String {
        let p = Theme.now.palette
        return [p.reading.light, p.reading.dark, p.ink.dark].map(Theme.Pair.hex).joined(separator: " ")
    }
    /// Gives an open page the colors of another theme.
    static let repaint = "document.getElementById('inwatch-theme')?.replaceChildren(css); globalThis.shades?.paint(colors)"

    static let script = #"""
    globalThis.shades = (() => { try {
        const meta = document.querySelector('meta[name=inwatch-shades]'), mark = meta?.content;
        if (mark == null) return null;
        const white = [255, 255, 255], ink = [23, 32, 46], enough = 4.5;
        // What the theme has in place of white, in a light and in a dark window, and its light text.
        const theme = s => s.split(' ').map(x => [1, 3, 5].map(i => parseInt(x.slice(i, i + 2), 16)));
        let [day, paper, pale] = theme(meta.dataset.colors);
        const night = matchMedia('(prefers-color-scheme: dark)'), sheet = new CSSStyleSheet(), name = 'data-inwatch-shade';
        document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];

        // MARK: Colors

        let canvas;
        const read = s => {
            if (s.startsWith('rgb')) { const n = s.match(/[\d.]+(e-?\d+)?/g).map(Number); return [n[0], n[1], n[2], n[3] ?? 1]; }
            // The other ways to write a color, such as oklch().
            canvas ??= new OffscreenCanvas(1, 1).getContext('2d', {willReadFrequently: true});
            canvas.clearRect(0, 0, 1, 1);
            canvas.fillStyle = s;
            canvas.fillRect(0, 0, 1, 1);
            const [r, g, b, a] = canvas.getImageData(0, 0, 1, 1).data;
            return [r, g, b, a / 255];
        };
        const css = (c, a = 1) => a < 1 ? `rgba(${c[0]}, ${c[1]}, ${c[2]}, ${a})` : `rgb(${c[0]}, ${c[1]}, ${c[2]})`;
        const over = (c, a, b) => [0, 1, 2].map(i => Math.round(c[i] * a + b[i] * (1 - a)));
        const line = v => (v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
        const curve = v => 255 * (v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055);
        const light = c => 0.2126 * line(c[0]) + 0.7152 * line(c[1]) + 0.0722 * line(c[2]);
        const contrast = (a, b) => { const x = light(a), y = light(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
        const same = (a, b) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
        // OKLab, where equal steps of lightness look equal in every color.
        const lab = c => {
            const [r, g, b] = c.map(line);
            const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b), m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b),
                s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
            return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
        };
        // A color that no screen can show gets paler until one can.
        const rgb = (L, a, b) => {
            for (let k = 1; ; k -= 0.1) {
                const x = Math.max(k, 0), l = (L + (0.3963377774 * a + 0.2158037573 * b) * x) ** 3, m = (L - (0.1055613458 * a + 0.0638541728 * b) * x) ** 3,
                    s = (L - (0.0894841775 * a + 1.291485548 * b) * x) ** 3;
                const c = [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s, -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s, -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s];
                if (x === 0 || c.every(v => v > -0.002 && v < 1.002)) return c.map(v => Math.round(Math.min(255, Math.max(0, curve(Math.max(0, v))))));
            }
        };
        const strong = (a, b) => Math.hypot(a, b) > 0.11;
        const cache = new Map();
        const kept = (kind, c, make) => {
            const k = kind + c;
            if (!cache.has(k)) cache.set(k, make(...lab(c)));
            return cache.get(k);
        };
        // Areas: white becomes the paper of the dark window, a little gray a little lighter than it. Dark areas stay.
        let [P, pa, pb] = lab(paper);
        const down = L => P + (1 - L) * 0.8;
        const area = (c, small) => kept(small ? 'button' : 'area', c, (L, a, b) =>
            L <= down(L) || (small && strong(a, b)) ? c : Math.hypot(a, b) < 0.02 ? rgb(down(L), pa, pb) : rgb(down(L), a, b));
        // Text: ink becomes nearly white, gray stays a little weaker than it.
        const text = c => kept('text', c, (L, a, b) => {
            const to = Math.max(L, 0.945 - Math.max(0, L - 0.24) * 0.7);
            return to === L ? c : Math.hypot(a, b) < 0.03 ? rgb(to, 0, -0.008) : rgb(to, a, b);
        });
        // Lines: seen, but never brighter than text.
        const rule = c => kept('rule', c, (L, a, b) => L > down(L) ? area(c, false) : L < 0.45 ? rgb(0.6, a, b) : c);

        // The nearest lightness at which a text can be read on all of these, or null if there is none.
        const readable = (c, backs) => {
            const worst = x => Math.min(...backs.map(b => contrast(x, b)));
            const now = worst(c);
            if (now >= enough) return c;
            // It was not meant to be weak, it was lost.
            if (now < 1.5) for (const x of [ink, pale]) if (worst(x) >= enough) return x;
            const [L, a, b] = lab(c), up = light(c) >= light(backs[0]);
            for (const by of up ? [0.02, -0.02] : [-0.02, 0.02])
                for (let l = L + by; l > -0.02 && l < 1.02; l += by) {
                    const x = rgb(Math.min(1, Math.max(0, l)), a, b);
                    if (worst(x) >= enough) return x;
                }
            return null;
        };

        // MARK: The message

        const words = e => { for (const n of e.childNodes) if (n.nodeType === 3 && /\S/.test(n.data)) return true; return false; };
        const some = e => /\S/.test(e.textContent);
        const first = e => { const w = document.createTreeWalker(e, NodeFilter.SHOW_TEXT); for (let n; n = w.nextNode();) if (/\S/.test(n.data)) return n.parentElement; };
        const colors = /(rgba?|color|(ok)?(lab|lch))\([^)]*\)/g;
        const loads = s => /url\("?(data|cid):/.test(s) || (mark.includes('pictures') && /url\("?https:/.test(s));
        // New colors by element, and which original one each came from.
        let given = new Map(), from = new Map(), plates = new Map(), seen = new WeakSet(), dark = false, wide = 0;

        // `was` and `now` are what is behind the element, before and after. A gradient has several colors.
        // `on` is the element they come from. `changed` is whether the text around it has a new color, which it would take on.
        const walk = (e, was, now, on, fade, changed) => {
            if (/^(STYLE|SCRIPT|TITLE|HEAD|META|TEMPLATE)$/i.test(e.tagName)) return;
            seen.add(e);
            const c = getComputedStyle(e), d = {}, opacity = +c.opacity;
            // Hidden on purpose, such as the line that lists show as a preview.
            if (opacity < 0.1) return;
            let filled = null;
            const holds = some(e);
            if (holds) {
                // A faded text gets the color that it seems to have, and is not faded itself.
                if (opacity < 1) { d['opacity'] = '1'; fade *= opacity; }
                if (c.mixBlendMode !== 'normal') d['mix-blend-mode'] = 'normal';
                if (c.filter !== 'none') d['filter'] = 'none';
            }

            // What is behind it.
            let image = c.backgroundImage;
            const back = read(c.backgroundColor), a = back[3] * fade;
            if (image !== 'none' && holds && (c.webkitBackgroundClip || c.backgroundClip).includes('text')) {
                filled = read(image.match(colors)?.[0] ?? css(ink));
                d['background-image'] = 'none';
                d['background-color'] = 'transparent';
            } else {
                const picture = image.includes('url(') && loads(image);
                const box = image !== 'none' || (a > 0 && dark) ? e.getBoundingClientRect() : null, size = box ? box.width * box.height : 0;
                if (a > 0) {
                    const flat = was.map(b => over(back, a, b));
                    let to = flat;
                    if (dark && !(a < 1 && on.picture)) {
                        const thin = !holds && box.height <= 4;
                        to = flat.map(x => thin ? rule(x) : area(x, size < 60000));
                    }
                    // White on white paper is the paper, also where that is not quite white.
                    if (!dark && flat.length === was.length) to = flat.map((x, i) => same(x, was[i]) ? now[i] : x);
                    // White on a bright button stays white. The button gets deeper.
                    const [L, x, y] = lab(to[0]), k = contrast(white, to[0]);
                    if (holds && to.length === 1 && k < enough && k > 1.8 && Math.hypot(x, y) > 0.08) {
                        const t = read(getComputedStyle(first(e)).color);
                        if (t[3] === 1 && lab(t)[0] > 0.9) for (let l = L; l > 0; l -= 0.02) {
                            to = [rgb(l, x, y)];
                            if (contrast(t, to[0]) >= enough) break;
                        }
                    }
                    [was, now] = [flat, to];
                    if (!to.every((x, i) => same(x, flat[i])) || (fade < 1)) d['background-color'] = css(to[0]);
                    on = {d, now, picture: a < 1 && on.picture};
                }
                if (picture && holds) {
                    if (dark && size > wide / 2) d['background-image'] = 'none';
                    else {
                        // The text was made for this picture, so both stay as they are, also until it has loaded.
                        now = was = [was[0]];
                        d['background-color'] = css(was[0]);
                        on = {d, now, picture: image};
                    }
                } else if (image.includes('gradient(')) {
                    const all = image.match(colors)?.map(read) ?? [], to = all.map(x => dark ? area(x.slice(0, 3).map(Math.round), size < 60000) : x);
                    if (all.length) {
                        if (dark) { let i = 0; d['background-image'] = image.replace(colors, () => css(to[i], all[i++][3])); }
                        const under = [was[0], now[0]];
                        was = all.map(x => over(x, x[3], under[0]));
                        now = to.map((x, i) => over(x, all[i][3], under[1]));
                        on = {d, now, picture: null};
                    }
                }
            }

            // Its own words, a list's numbers, or the words in place of a picture.
            if (words(e) || e.tagName === 'LI' || (e.tagName === 'IMG' && e.alt)) {
                const fill = filled ?? read(c.webkitTextFillColor || c.color), own = read(c.color), sees = filled ? 1 : fill[3];
                if (parseFloat(c.fontSize) <= 2) { if (dark) d['color'] = 'transparent'; } else if (sees > 0.05) {
                    const old = over(fill, sees * fade, was[0]);
                    if (on.picture && contrast(old, was[0]) < enough && !on.veil) {
                        on.veil = true;
                        on.d['background-image'] = `linear-gradient(${css(now[0], 0.8)}, ${css(now[0], 0.8)}), ${on.picture}`;
                    }
                    const wish = dark && !same(was[0], now[0]) && light(now[0]) < 0.18 ? text(old) : old;
                    let to = readable(wish, now);
                    if (!to) {
                        // Nothing can be read on all of a gradient from light to dark.
                        now.length = 1;
                        on.d['background-image'] = 'none';
                        on.d['background-color'] = css(now[0]);
                        to = readable(wish, now);
                    }
                    if (changed || !same(to, own) || own[3] < 1 || filled) {
                        d['color'] = css(to);
                        from.set(css(to), c.color);
                        changed = true;
                        if (filled || c.webkitTextFillColor !== c.color) d['-webkit-text-fill-color'] = 'currentcolor';
                        if (!same(to, old) && c.textShadow !== 'none') d['text-shadow'] = 'none';
                    }
                    // Nobody knows what the picture shows under these words. A soft edge in the color they were made for sets them apart.
                    if (on.picture) d['text-shadow'] = [1, 1, 2, 2, 2, 4, 4].map(n => `0 0 ${n}px ${css(now[0])}`).join();
                }
            }
            if (dark) {
                for (const s of ['top', 'right', 'bottom', 'left']) {
                    if (c.getPropertyValue(`border-${s}-width`) === '0px') continue;
                    const v = read(c.getPropertyValue(`border-${s}-color`));
                    if (v[3] > 0) d[`border-${s}-color`] = css(light(now[0]) < 0.18 && !same(was[0], now[0]) ? rule(v.slice(0, 3).map(Math.round)) : v, v[3]);
                }
                if (e.tagName === 'IMG' && light(was[0]) > 0.4 && light(now[0]) < 0.18) plates.set(e, was[0]);
            }
            given.set(e, d);
            for (const x of e.children) walk(x, was, now, on, fade, changed);
        };

        // A picture with clear parts, such as a black logo, needs the color it was drawn for behind it. Behind others nobody sees that.
        const plate = e => {
            const c = plates.get(e);
            if (!c || !e.complete || e.naturalWidth <= 4 || e.naturalHeight <= 4) return false;
            const b = e.getBoundingClientRect(), shape = (b.width / b.height) / (e.naturalWidth / e.naturalHeight);
            // Clear pictures that only keep things apart are small, or stretched.
            if (b.width < 12 || b.height < 12 || shape > 2 || shape < 0.5) return false;
            plates.delete(e);
            Object.assign(given.get(e), {'background-color': css(c), 'border-radius': '3px'});
            return true;
        };

        // A light page is measured and copied on white, whatever paper the theme has.
        const base = scheme => `*{color-scheme:${scheme}!important}` + (scheme === 'light' ? `:root{--inwatch-paper:${css(white)}!important;--inwatch-ink:${css(ink)}!important}` : '');
        // An important rule in a layer wins over every rule of the message, whatever that says.
        const layer = s => sheet.replaceSync(`@layer inwatch{${s}}`);
        let rules = '';
        const write = () => {
            const ids = new Map();
            for (const [e, d] of given) {
                const l = Object.entries(d);
                if (!l.length) { if (e.hasAttribute(name)) e.removeAttribute(name); continue; }
                // Only what stands in the element itself is stronger than the layer.
                for (const [p] of l) if (e.style?.getPropertyPriority(p)) e.style.setProperty(p, e.style.getPropertyValue(p));
                const s = l.map(([p, v]) => `${p}:${v}!important`).join(';');
                if (!ids.has(s)) ids.set(s, ids.size + 1);
                e.setAttribute(name, ids.get(s));
            }
            rules = base(dark ? 'dark' : 'light') + [...ids].map(([s, i]) => `[${name}="${i}"]{${s}}`).join('');
            // What a style sheet adds before or after a text is not in the page, so it follows that text.
            if (dark && /::?(before|after)/.test([...document.querySelectorAll('style')].map(s => s.textContent).join())) rules += '*::before,*::after{color:inherit!important;background-color:transparent!important}';
            layer(rules);
        };
        const apply = () => {
            dark = night.matches;
            for (const e of document.querySelectorAll(`[${name}]`)) e.removeAttribute(name);
            layer(base('light'));
            [given, from, plates] = [new Map(), new Map([[css(pale), css(ink)]]), new Map()];
            const b = document.body.getBoundingClientRect(), start = [dark ? paper : day];
            wide = b.width * b.height;
            walk(document.documentElement, [white], start, {d: {}, now: start, picture: null}, 1, dark || !same(day, white));
            for (const e of [...plates.keys()]) plate(e);
            write();
        };

        // MARK: When

        apply();
        night.addEventListener('change', apply);
        document.addEventListener('load', ev => { if (plate(ev.target)) write(); }, true);
        // A message may have other colors for a narrow window.
        let width = innerWidth, later;
        addEventListener('resize', () => {
            if (innerWidth === width) return;
            width = innerWidth;
            clearTimeout(later);
            later = setTimeout(apply, 200);
        });
        // What is copied goes to places that are not dark, such as a message being written.
        for (const kind of ['copy', 'cut', 'dragstart']) document.addEventListener(kind, () => {
            if (!dark && same(day, white)) return;
            layer(base('light'));
            setTimeout(() => layer(rules));
        });
        if (mark.includes('editing')) new MutationObserver(l => {
            const added = l.flatMap(m => [...m.addedNodes]).filter(n => n.nodeType === 1 && n.isConnected).flatMap(n => [n, ...n.querySelectorAll('*')]).filter(e => !seen.has(e));
            let colored = false;
            for (const e of added) {
                seen.add(e);
                // When lines are joined, WebKit writes the color on the screen into the text. It would be sent.
                if (dark) for (const p of ['color', 'background-color', 'caret-color']) {
                    const old = from.get(e.style?.getPropertyValue(p));
                    if (old) e.style.setProperty(p, old);
                }
                if (/color|background/i.test(e.getAttribute('style') ?? '') || e.hasAttribute('color') || e.hasAttribute('bgcolor') || e.hasAttribute('background') || e.tagName === 'A') colored = true;
            }
            if (colored) apply();
        }).observe(document.body, {childList: true, subtree: true});

        return {
            apply,
            paint(s) {
                [day, paper, pale] = theme(s);
                [P, pa, pb] = lab(paper);
                cache.clear();
                apply();
            },
            // The text with its own colors, as it is saved and sent.
            html() {
                const b = document.body.cloneNode(true);
                for (const e of b.querySelectorAll(`[${name}]`)) e.removeAttribute(name);
                return b.innerHTML;
            },
        };
    } catch (e) {
        // The message is still shown, with the colors it has.
        return null;
    } finally { globalThis.curtain?.replaceSync(''); } })();

    """#

    /// Runs before the message is there, so that a white one is not seen for a moment in a dark window.
    static let before = "if (matchMedia('(prefers-color-scheme: dark)').matches) { globalThis.curtain = new CSSStyleSheet(); curtain.replaceSync('body{visibility:hidden!important}'); document.adoptedStyleSheets = [curtain]; }"
    /// Before a page is there, its text is empty, and that must not replace what was written. The part above runs once it is
    /// there. It can be null, so only its name counts.
    static let onlyIfThere = "if (!('shades' in globalThis) || document.readyState === 'loading') return null;"
    /// The text being written, as it is saved and sent.
    static let html = "(globalThis.shades?.html() ?? document.body.innerHTML)"
}
