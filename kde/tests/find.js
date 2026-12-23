.pragma library

function first(item, fits) {
    if (!item.visible)
        return null;
    if (fits(item))
        return item;
    for (const child of item.children) {
        const found = first(child, fits);
        if (found)
            return found;
    }
    return null;
}

function button(item, text) {
    return first(item, i => i.text === text && i.clicked !== undefined && i.down !== undefined);
}

function text(item, text) {
    return first(item, i => i.text === text && i.contentHeight !== undefined);
}
