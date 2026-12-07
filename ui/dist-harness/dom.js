/**
 * The small slice of the DOM the UI needs, and a builder over it.
 *
 * Text only ever reaches the page through `textContent` and `append(string)`, never as
 * markup, so text from the project log (titles, notes, questions) cannot inject elements.
 */
const SVG_NS = "http://www.w3.org/2000/svg";
export function makeDom(doc) {
    const fill = (node, props, children) => {
        if (props.class !== undefined) {
            node.setAttribute("class", props.class);
        }
        for (const [name, value] of Object.entries(props.attrs ?? {})) {
            if (value !== undefined) {
                node.setAttribute(name, String(value));
            }
        }
        for (const [type, listener] of Object.entries(props.on ?? {})) {
            node.addEventListener(type, listener);
        }
        for (const child of children) {
            if (child !== null && child !== undefined && child !== false) {
                node.append(child);
            }
        }
        return node;
    };
    return {
        h: (tag, props = {}, ...children) => fill(doc.createElement(tag), props, children),
        svg: (tag, props = {}, ...children) => fill(doc.createElementNS(SVG_NS, tag), props, children),
    };
}
