/// What the page a message is written in can do. It runs beside the page, which cannot reach it.
extension Editor {
    /// Remembers where the cursor was, because the field for the address takes the keyboard.
    static let links = """
    let mark;
    globalThis.linkHere = () => {
        const s = getSelection();
        mark = s.rangeCount ? s.getRangeAt(0).cloneRange() : null;
        const n = s.anchorNode, a = (n?.nodeType === 1 ? n : n?.parentElement)?.closest('a');
        if (a) { mark = document.createRange(); mark.selectNodeContents(a); }
        return a?.getAttribute('href') ?? '';
    };
    globalThis.addLink = (to, shown) => {
        document.body.focus();
        const s = getSelection();
        if (mark) { s.removeAllRanges(); s.addRange(mark); }
        if (s.isCollapsed) {
            const a = document.createElement('a');
            a.href = to; a.textContent = shown;
            document.execCommand('insertHTML', false, a.outerHTML);
        } else document.execCommand('createLink', false, to);
    };

    """

    static let script = links + """
    document.body.contentEditable = 'true';
    document.execCommand('defaultParagraphSeparator', false, 'div');
    document.addEventListener('input', () => tell('typed'));
    document.addEventListener('paste', e => {
        const f = [...e.clipboardData.files].find(f => f.type.startsWith('image/'));
        if (!f || e.clipboardData.types.includes('text/html')) return;
        e.preventDefault();
        const r = new FileReader();
        r.onload = () => tell('picture', {data: r.result.split(',')[1], mime: f.type});
        r.readAsDataURL(f);
    });
    globalThis.start = () => {
        document.body.focus();
        const s = getSelection(), r = document.createRange();
        r.setStart(document.body.firstChild || document.body, 0);
        s.removeAllRanges(); s.addRange(r);
    };
    // Where the cursor was, for when a sheet has the keyboard.
    let place;
    document.addEventListener('selectionchange', () => {
        const s = getSelection();
        if (s.rangeCount && document.body.contains(s.anchorNode)) place = s.getRangeAt(0).cloneRange();
    });
    const oldOffer = () => [...document.querySelectorAll('.inwatch-times')].find(e => !e.closest('.inwatch-quote'));
    globalThis.offered = () => ({...(oldOffer()?.dataset ?? {})});
    globalThis.unchanged = html => {
        const t = document.createElement('div');
        t.innerHTML = html;
        return {same: t.textContent === oldOffer()?.textContent ? 'yes' : 'no'};
    };
    globalThis.offer = (html, marks, replace) => {
        const old = replace && oldOffer(), s = getSelection(), e = document.createElement('div');
        e.className = 'inwatch-times';
        Object.assign(e.dataset, marks);
        e.innerHTML = html;
        if (old) old.replaceWith(e);
        else {
            const r = place ?? document.createRange();
            if (!place) r.setStart(document.body, 0);
            r.deleteContents();
            // Between lines, never inside one: the line with the cursor stays whole above it.
            let line = r.startContainer;
            while (line.parentNode && line !== document.body && line.parentNode !== document.body && !line.parentNode.matches('.inwatch-quote,.inwatch-signature')) line = line.parentNode;
            if (line === document.body) document.body.insertBefore(e, document.body.childNodes[r.startOffset] ?? null);
            else if (line.textContent.trim() || line.querySelector?.('img')) line.after(e);
            else line.replaceWith(e);
        }
        // A line of its own to go on writing in.
        let next = e.nextElementSibling;
        if (!next || next.matches('.inwatch-quote,.inwatch-signature') || next.textContent.trim()) {
            next = document.createElement('div');
            next.innerHTML = '<br>';
            e.after(next);
        }
        s.collapse(next, 0);
    };
    tell('ready');
    """
}
