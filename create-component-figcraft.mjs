import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';

const root = process.cwd();
const require = createRequire(path.join(root, '..', 'MCL', 'figFile', 'scripts', 'package.json'));
const { strFromU8, strToU8, unzipSync, zipSync } = require('fflate');
const svgpath = require(path.join(root, '..', 'MCL', 'figFile', 'scripts', 'node_modules', 'svgpath'));
const sourceZip = unzipSync(fs.readFileSync(path.join(root, 'LCL-UI&UX.figcraft')));
const sourceDoc = JSON.parse(strFromU8(sourceZip['document.json']));
const styleIds = new Set((sourceDoc.styles || []).map(x => x.id));
const variableIds = new Set((sourceDoc.variables?.variables || []).map(x => x.id));

const doc = {
  format: 'figcraft', version: 1, imageIndex: [], name: 'LCL / Component Library', pages: [], nodes: {}, next_id: 1,
  styles: sourceDoc.styles || [], variables: sourceDoc.variables, document_colors: sourceDoc.document_colors || [],
  current_page: 1, comments: [],
};

const palette = {
  classic: {
    key: 'classic', label: '\u9ED8\u8BA4\u4E3B\u9898', sourceTheme: 'classic', collection: 'C:classic', mode: 'M:classic',
    bg: '#070c15', surface: '#071224b8', card: '#0d192dcc', control: '#02081751', subtle: '#a8c8ee15',
    border: '#b6d0ee22', strongBorder: '#b6d0ee44', text: '#f6f8fc', secondary: '#d7e0ee', muted: '#aab9cb',
    icon: '#98a4b7', accent: '#ffb347', active: '#ff9e22', hover: '#ffc46c', danger: '#f7abab', themeForeground: '#241707',
    radius: 9, controlHeight: 36, font: 'Microsoft YaHei UI',
    vars: { bg: 'V:classic-canvas', surface: 'V:classic-glass', card: 'V:classic-glass', control: 'V:classic-pill', border: 'V:classic-border', text: 'V:classic-text', muted: 'V:classic-muted', icon: 'V:classic-icon', accent: 'V:classic-accent', active: 'V:classic-active', themeForeground: 'V:classic-theme-foreground' },
    styles: { bg: 'S:classic-canvas', surface: 'S:classic-glass', card: 'S:classic-glass', control: 'S:classic-pill', border: 'S:classic-border', text: 'S:classic-text', muted: 'S:classic-muted', icon: 'S:classic-icon', accent: 'S:classic-accent', active: 'S:classic-active', themeForeground: 'S:classic-theme-foreground' },
  },
  linear: {
    key: 'linear', label: 'Linear', sourceTheme: 'linear-style', collection: 'C:LCL', mode: 'M:linear',
    bg: '#0a0a0b', surface: '#ffffff08', card: '#ffffff0f', control: '#ffffff0f', subtle: '#ffffff0f',
    border: '#ffffff1a', strongBorder: '#ffffff33', text: '#ffffff', secondary: '#ffffffb3', muted: '#8a8a94',
    icon: '#ffffff99', accent: '#5e6ad2', active: '#5e6ad2', hover: '#737de0', danger: '#eb5757', themeForeground: '#ffffff',
    radius: 8, controlHeight: 36, font: 'Inter',
    vars: { bg: 'V:color-color-near-black', surface: 'V:color-color-panel', card: 'V:color-panel-hover', control: 'V:color-panel-hover', border: 'V:color-border', text: 'V:color-text', secondary: 'V:color-secondary-text', muted: 'V:color-muted', icon: 'V:color-icon', accent: 'V:color-color-indigo' },
    styles: { bg: 'S:color-color-near-black', surface: 'S:color-color-panel', card: 'S:color-panel-hover', control: 'S:color-panel-hover', border: 'S:color-border', text: 'S:color-text', secondary: 'S:color-secondary-text', muted: 'S:color-muted', icon: 'S:color-icon', accent: 'S:color-color-indigo' },
  },
  'winui-light': {
    key: 'winui', label: 'WinUI \u00B7 \u6D45\u8272', sourceTheme: 'winui', collection: 'C:winui', mode: 'M:winui-light',
    bg: '#eef3f9', surface: '#f8faff', card: '#ffffff', control: '#ffffffc9', subtle: '#00000009', border: '#00000012', strongBorder: '#0000003b',
    text: '#1a1a1a', secondary: '#35363a', muted: '#5d5e61', icon: '#45464a', accent: '#0060b8', active: '#0060b8', hover: '#196ebf', danger: '#b10e1c', themeForeground: '#ffffff',
    radius: 4, controlHeight: 32, font: 'Segoe UI',
    vars: { bg: 'V:winui-canvas', surface: 'V:winui-layer', card: 'V:winui-card', control: 'V:winui-control', subtle: 'V:winui-subtle', border: 'V:winui-border', strongBorder: 'V:winui-strong-border', text: 'V:winui-text', muted: 'V:winui-muted', icon: 'V:winui-icon', accent: 'V:winui-accent', themeForeground: 'V:winui-theme-foreground' },
    styles: { bg: 'S:winui-light-canvas', surface: 'S:winui-light-layer', card: 'S:winui-light-card', control: 'S:winui-light-control', subtle: 'S:winui-light-subtle', border: 'S:winui-light-border', strongBorder: 'S:winui-light-strong-border', text: 'S:winui-light-text', muted: 'S:winui-light-muted', icon: 'S:winui-light-icon', accent: 'S:winui-light-accent', themeForeground: 'S:winui-light-theme-foreground' },
  },
  'winui-dark': {
    key: 'winui', label: 'WinUI \u00B7 \u6DF1\u8272', sourceTheme: 'winui', collection: 'C:winui', mode: 'M:winui-dark',
    bg: '#202329', surface: '#28292d', card: '#333438', control: '#ffffff0f', subtle: '#ffffff10', border: '#ffffff12', strongBorder: '#ffffff38',
    text: '#ffffff', secondary: '#e5e5e5', muted: '#c6c6c8', icon: '#e5e5e5', accent: '#60ccff', active: '#60ccff', hover: '#58bde9', danger: '#ff99a4', themeForeground: '#001e2b',
    radius: 4, controlHeight: 32, font: 'Segoe UI',
    vars: { bg: 'V:winui-canvas', surface: 'V:winui-layer', card: 'V:winui-card', control: 'V:winui-control', subtle: 'V:winui-subtle', border: 'V:winui-border', strongBorder: 'V:winui-strong-border', text: 'V:winui-text', muted: 'V:winui-muted', icon: 'V:winui-icon', accent: 'V:winui-accent', themeForeground: 'V:winui-theme-foreground' },
    styles: { bg: 'S:winui-dark-canvas', surface: 'S:winui-dark-layer', card: 'S:winui-dark-card', control: 'S:winui-dark-control', subtle: 'S:winui-dark-subtle', border: 'S:winui-dark-border', strongBorder: 'S:winui-dark-strong-border', text: 'S:winui-dark-text', muted: 'S:winui-dark-muted', icon: 'S:winui-dark-icon', accent: 'S:winui-dark-accent', themeForeground: 'S:winui-dark-theme-foreground' },
  },
};

function color(value) {
  let hex = String(value).replace(/^#/, '');
  if (hex.length === 3 || hex.length === 4) hex = [...hex].map(x => x + x).join('');
  if (hex.length !== 6 && hex.length !== 8) throw new Error(`Unsupported color: ${value}`);
  return { r: parseInt(hex.slice(0, 2), 16) / 255, g: parseInt(hex.slice(2, 4), 16) / 255, b: parseInt(hex.slice(4, 6), 16) / 255, a: hex.length === 8 ? parseInt(hex.slice(6), 16) / 255 : 1 };
}
function solid(value) { return { type: 'solid', color: color(value), opacity: 1, visible: true, blend: 'normal' }; }
function addNode(type, name, parent, x, y, width, height, extra = {}) {
  const id = doc.next_id++;
  const node = { id, name, type, ...(parent ? { parent } : {}), transform: [1, 0, 0, 1, x, y], width, height, ...extra };
  if (['page', 'frame', 'group', 'component', 'componentSet', 'instance'].includes(type)) node.children = [];
  doc.nodes[id] = node;
  if (parent) doc.nodes[parent].children.push(id);
  return node;
}
function modeOf(theme) { return { [theme.collection]: theme.mode }; }
function styleId(theme, token) { const id = theme.styles?.[token]; return id && styleIds.has(id) ? id : undefined; }
function variableId(theme, token) { const id = theme.vars?.[token]; return id && variableIds.has(id) ? id : undefined; }
function rounded(node, radius) { node.corners = { radii: [radius, radius, radius, radius], smoothing: 0 }; return node; }
function setPaint(node, field, theme, token, value, bind = true) {
  node[field] = [solid(value)];
  const style = styleId(theme, token); const variable = bind ? variableId(theme, token) : undefined;
  if (style) node.styles = { ...(node.styles || {}), [field === 'fills' ? 'fill' : 'stroke']: style };
  if (variable) node.bound = { ...(node.bound || {}), [`${field}/0/color`]: variable };
  node.var_modes = { ...(node.var_modes || {}), ...modeOf(theme) };
  return node;
}
function setStroke(node, theme, token = 'border', value = theme.border, weight = 1) {
  setPaint(node, 'strokes', theme, token, value);
  node.stroke = { weight, align: 'inside', sides: null, cap_start: 'none', cap_end: 'none', join: 'miter', miter_limit: 4, dashes: [] };
  return node;
}
function setGradient(node, theme) {
  node.fills = [{ type: 'gradient', kind: 'linear', stops: [{ color: color(theme.accent), position: 0 }, { color: color('#8b5cf6'), position: 1 }], from: [0, 0.5], to: [1, 0.5], width: [1, 0], opacity: 1, visible: true, blend: 'normal' }];
  node.var_modes = { ...(node.var_modes || {}), ...modeOf(theme) };
  return node;
}

function addText(parent, name, characters, x, y, width, height, theme, token = 'text', size = 13, weight = 'Regular', options = {}) {
  const node = addNode('text', name, parent, x, y, width, height, {
    characters, auto_resize: 'widthAndHeight', align_h: options.alignH || 'left', align_v: options.alignV || 'top',
    style: { font_family: options.fontFamily || theme.font, font_style: weight, font_size: size,
      line_height: { unit: 'pixels', value: options.lineHeight || Math.round(size * 1.4 * 100) / 100 },
      letter_spacing: { unit: 'pixels', value: 0 }, decoration: 'none', case: 'original' },
  });
  setPaint(node, 'fills', theme, token, options.color || theme[token] || theme.text);
  return node;
}
function addRect(parent, name, x, y, width, height, theme, token = 'surface', options = {}) {
  const node = addNode('rectangle', name, parent, x, y, width, height, {});
  setPaint(node, 'fills', theme, token, options.color || theme[token] || theme.surface, options.bind !== false);
  if (options.stroke !== false) setStroke(node, theme, options.strokeToken || 'border', options.strokeColor || theme.border, options.strokeWeight || 1);
  rounded(node, options.radius ?? theme.radius);
  if (options.pluginData) node.plugin_data = options.pluginData;
  return node;
}
function addFrame(parent, name, x, y, width, height, theme, options = {}) {
  const node = addNode('frame', name, parent, x, y, width, height, { clip: options.clip ?? true });
  if (options.fillToken || options.color) setPaint(node, 'fills', theme, options.fillToken || 'surface', options.color || theme[options.fillToken || 'surface']);
  if (options.stroke !== false && (options.strokeToken || options.strokeColor)) setStroke(node, theme, options.strokeToken || 'border', options.strokeColor || theme.border, options.strokeWeight || 1);
  if (options.radius !== undefined) rounded(node, options.radius);
  node.var_modes = { ...(node.var_modes || {}), ...modeOf(theme) };
  if (options.pluginData) node.plugin_data = options.pluginData;
  return node;
}
function addIcon(parent, name, glyph, x, y, size, theme, token = 'icon') {
  const paths = {
    cube: 'm12 2.5 9 5v9l-9 5-9-5v-9z M3 7.5l9 5 9-5m-9 5v9 M7.5 5l9 5',
    play: 'M8 4.5v15l12-7.5z',
    search: 'M16 10a6 6 0 1 1-12 0 6 6 0 0 1 12 0z M15 15l5 5',
    home: 'M3.5 10 12 2.5 20.5 10v10.2c0 .7-.6 1.3-1.3 1.3H4.8c-.7 0-1.3-.6-1.3-1.3z M9 21.5V12h6v9.5',
    grid: 'M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v-7h-7z',
    download: 'M12 3v12m-4-4 4 4 4-4 M3 15v4a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-4',
    settings: 'm12 2 8.5 5v10l-8.5 5-8.5-5V7z M15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0Z',
    chevronLeft: 'm15 5-7 7 7 7', chevronRight: 'm9 5 7 7-7 7', chevronDown: 'm5 9 7 7 7-7',
    close: 'm6 6 12 12 M18 6 6 18', check: 'm5 12 4 4L19 6',
    menu: 'M4 6h16M4 12h16M4 18h16', plus: 'M12 5v14M5 12h14', more: 'M5 12h.01M12 12h.01M19 12h.01',
    info: 'M12 21a9 9 0 1 1 0-18 9 9 0 0 1 0 18z M12 10v6m0-9h.01',
  };
  const key = paths[glyph] ? glyph : ({ '#': 'cube', '>': 'chevronRight', '<': 'chevronLeft', 'v': 'chevronDown', x: 'close', '*': 'check', '?': 'search', '=': 'menu', '+': 'plus', '...': 'more', '[]': 'info', H: 'home', G: 'grid', D: 'download', S: 'settings' }[glyph]);
  if (!key || !paths[key]) return addText(parent, name, glyph, x, y, size, size, theme, token, size, 'Regular', { alignH: 'center', alignV: 'middle', lineHeight: size, fontFamily: 'Segoe UI Symbol' });
  return addVectorPath(parent, name, paths[key], x, y, size, theme, token);
}
function addVectorPath(parent, name, d, x, y, size, theme, token = 'icon') {
  const scale = size / 24; const parsed = svgpath(d).abs().unshort().unarc().matrix([scale, 0, 0, scale, 0, 0]);
  const network = { vertices: [], segments: [], regions: [] }; let current; let first; let loop = [];
  const vertex = (vx, vy) => { network.vertices.push({ x: vx, y: vy, radius: 0 }); return network.vertices.length - 1; };
  const segment = (next, ta = [0, 0], tb = [0, 0]) => { loop.push(network.segments.length); network.segments.push({ a: current, b: next, ta, tb }); current = next; };
  parsed.iterate(command => {
    const code = command[0]; const previous = network.vertices[current];
    if (code === 'M') { current = vertex(command[1], command[2]); first = current; loop = []; }
    else if (code === 'L') segment(vertex(command[1], command[2]));
    else if (code === 'H') segment(vertex(command[1], previous.y));
    else if (code === 'V') segment(vertex(previous.x, command[1]));
    else if (code === 'C') segment(vertex(command[5], command[6]), [command[1] - previous.x, command[2] - previous.y], [command[3] - command[5], command[4] - command[6]]);
    else if (code === 'Q') segment(vertex(command[3], command[4]), [(command[1] - previous.x) * 2 / 3, (command[2] - previous.y) * 2 / 3], [(command[1] - command[3]) * 2 / 3, (command[2] - command[4]) * 2 / 3]);
    else if (code === 'Z' && current !== first) { segment(first); if (loop.length) network.regions.push({ loops: [loop], winding: 'nonZero' }); }
  });
  const node = addNode('vector', name, parent, x, y, size, size, { network, fills: [] });
  setPaint(node, 'strokes', theme, token, theme[token] || theme.icon);
  node.stroke = { weight: Math.max(1, 1.8 * scale), align: 'center', sides: null, cap_start: 'round', cap_end: 'round', join: 'round', miter_limit: 4, dashes: [] };
  return node;
}
function addButton(parent, name, x, y, width, label, theme, variant = 'primary', options = {}) {
  const height = options.height || theme.controlHeight;
  const node = addFrame(parent, name, x, y, width, height, theme, { radius: options.radius ?? theme.radius, strokeToken: 'border', fillToken: 'control' });
  if (variant === 'primary') {
    if (theme.key === 'linear') setGradient(node, theme); else setPaint(node, 'fills', theme, 'accent', theme.accent);
    setStroke(node, theme, 'accent', theme.accent, 0);
  } else if (variant === 'hover') {
    setPaint(node, 'fills', theme, 'subtle', theme.subtle, Boolean(theme.vars.subtle));
  }
  const textToken = variant === 'primary' ? 'themeForeground' : variant === 'danger' ? 'danger' : 'text';
  const labelX = options.icon ? (theme.key === 'winui' ? 47 : theme.key === 'linear' ? 40 : 38) : 12;
  addText(node.id, 'Label', label, labelX, (height - 20) / 2, width - labelX - 12, 20, theme, textToken, 13, theme.key === 'winui' ? 'Regular' : 'Semibold', { alignH: options.icon ? 'left' : 'center', alignV: 'middle', lineHeight: 20 });
  if (variant === 'danger') {
    const labelNode = doc.nodes[node.children[node.children.length - 1]];
    labelNode.fills = [solid(theme.danger)]; delete labelNode.bound; delete labelNode.styles;
  }
  if (options.icon) addIcon(node.id, 'Leading icon', options.icon, labelX - 25, (height - 18) / 2, 18, theme, variant === 'primary' ? 'themeForeground' : 'icon');
  return node;
}
function addField(parent, name, x, y, width, theme, text, options = {}) {
  const node = addFrame(parent, name, x, y, width, options.height || theme.controlHeight, theme, { radius: options.radius ?? theme.radius, fillToken: options.fillToken || 'control', strokeToken: options.focus ? 'accent' : 'border' });
  if (options.icon) addIcon(node.id, 'Field icon', options.icon, 10, 8, 18, theme, 'icon');
  addText(node.id, 'Value', text, options.icon ? 36 : 12, 8, width - (options.icon ? 48 : 24), 20, theme, options.muted ? 'muted' : 'text', 13, 'Regular', { alignV: 'middle', lineHeight: 20 });
  return node;
}
function setComponentMetadata(node, spec, theme) {
  node.description = `\u53EF\u7F16\u8F91\u4E3B\u7EC4\u4EF6 \u00B7 ${spec.name}`;
  node.plugin_data = { 'mcl/component-source': spec.source, 'mcl/source-dom': spec.dom || spec.name, 'mcl/theme': theme.sourceTheme, 'mcl/mode': theme.mode, 'mcl/component-role': spec.role || 'shared UI component', 'mcl/editable': 'true', 'mcl/css': JSON.stringify(spec.css || {}) };
}
function componentRoot(board, spec, theme, x, y, width = 340, height = 142, options = {}) {
  const rootNode = addNode('component', spec.name, board, x, y, width, height, { clip: true });
  setPaint(rootNode, 'fills', theme, 'surface', theme.surface); setStroke(rootNode, theme, 'border', theme.border, 1); rounded(rootNode, options.radius ?? Math.max(theme.radius, 8));
  rootNode.var_modes = modeOf(theme); setComponentMetadata(rootNode, spec, theme);
  addText(rootNode.id, 'Component name', spec.name, 14, 11, width - 28, 20, theme, 'text', 13, 'Semibold', { lineHeight: 20 });
  addText(rootNode.id, 'Source', spec.source, 14, 34, width - 28, 16, theme, 'muted', 10, 'Regular', { lineHeight: 16 });
  const specimenY = options.specimenY || 60;
  const specimen = addFrame(rootNode.id, 'Editable specimen', 14, specimenY, width - 28, height - specimenY - 12, theme, { fillToken: options.specimenToken || 'control', radius: Math.max(4, theme.radius), stroke: false, pluginData: { 'mcl/specimen': 'editable', 'mcl/state': spec.state || 'default' } });
  return { root: rootNode, specimen };
}

function addStandardComponents(board, theme, xs, y) {
  const specs = [
    { name: 'Button / Primary', source: 'src/ui/controls.rs :: ButtonVariant::Primary', variant: 'primary', css: { class: '.button.primary', height: theme.controlHeight, radius: theme.radius } },
    { name: 'Button / Secondary', source: 'src/ui/controls.rs :: ButtonVariant::Secondary', variant: 'secondary', css: { class: '.button.secondary', height: theme.controlHeight, radius: theme.radius } },
    { name: 'Button / Danger', source: 'src/ui/controls.rs :: ButtonVariant::Danger', variant: 'danger', css: { class: '.button.danger', height: theme.controlHeight, radius: theme.radius } },
    { name: 'Button / Icon', source: 'src/ui/controls.rs :: IconButton', variant: 'icon', css: { class: '.icon-button', size: 40, radius: theme.radius } },
  ];
  specs.forEach((spec, i) => {
    const { specimen } = componentRoot(board, spec, theme, xs[i], y);
    if (i === 0) addButton(specimen.id, 'Primary button', 16, 15, 138, '\u542F\u52A8\u6E38\u620F', theme, 'primary', { icon: 'play' });
    if (i === 1) addButton(specimen.id, 'Secondary button', 16, 15, 138, '\u7BA1\u7406\u5B9E\u4F8B', theme, 'secondary');
    if (i === 2) addButton(specimen.id, 'Danger button', 16, 15, 138, '\u79FB\u9664\u5B9E\u4F8B', theme, 'danger');
    if (i === 3) ['+', '...', 'x'].forEach((glyph, n) => {
      const icon = addFrame(specimen.id, `Icon button ${n + 1}`, 16 + n * 50, 12, 40, 40, theme, { fillToken: n === 0 ? 'subtle' : 'control', radius: theme.radius, strokeToken: 'border' });
      addIcon(icon.id, 'Icon', glyph, 0, 0, 40, theme, n === 1 ? 'accent' : 'icon');
    });
  });
}

function addFormComponents(board, theme, xs, y) {
  const specs = [
    { name: 'TextInput', source: 'src/ui/controls.rs :: TextInput', css: { class: '.field', height: theme.controlHeight, radius: theme.radius } },
    { name: 'SearchInput', source: 'src/ui/controls.rs :: SearchInput', css: { class: '.search', height: theme.controlHeight, radius: theme.radius } },
    { name: 'Select / PickerTrigger', source: 'src/ui/controls/picker.rs :: Select + PickerTrigger', css: { class: '.picker-trigger', height: theme.controlHeight, radius: theme.radius } },
    { name: 'PickerMenu', source: 'src/ui/controls/picker.rs :: PickerMenu + PickerItem', css: { class: '.picker-menu', radius: theme.radius } },
  ];
  specs.forEach((spec, i) => {
    const { specimen } = componentRoot(board, spec, theme, xs[i], y, 340, 184);
    if (i === 0) {
      addField(specimen.id, 'Text field', 16, 10, 248, theme, '\u5B9E\u4F8B\u540D\u79F0');
      addField(specimen.id, 'Focused field', 16, 54, 248, theme, 'Fabric 1.21.1', { focus: true });
    }
    if (i === 1) {
      addField(specimen.id, 'Search field', 16, 10, 248, theme, '\u641C\u7D22\u7248\u672C', { icon: '?', muted: true });
      addField(specimen.id, 'Search field focused', 16, 54, 248, theme, '1.21.1', { icon: '?', focus: true });
    }
    if (i === 2) {
      const select = addFrame(specimen.id, 'Select trigger', 16, 32, 248, theme.controlHeight, theme, { fillToken: 'control', radius: theme.radius, strokeToken: 'border' });
      addText(select.id, 'Selected option', '\u6B63\u5F0F\u7248', 12, 8, 170, 20, theme, 'text', 13, 'Regular', { lineHeight: 20 });
      addIcon(select.id, 'Chevron', 'v', 212, 4, 24, theme, 'icon');
    }
    if (i === 3) {
      const menu = addFrame(specimen.id, 'Picker menu', 16, 0, 252, 112, theme, { fillToken: 'card', radius: Math.max(theme.radius, 8), strokeToken: 'border' });
      ['\u6B63\u5F0F\u7248', '\u9884\u89C8\u7248', '\u611A\u4EBA\u8282\u7248'].forEach((label, n) => {
        const item = addFrame(menu.id, `Picker item ${n + 1}`, 8, 4 + n * 32, 236, 28, theme, { fillToken: n === 0 ? 'subtle' : 'card', radius: Math.max(4, theme.radius), stroke: false });
        addText(item.id, 'Item label', label, 10, 4, 180, 20, theme, n === 0 ? 'text' : 'secondary', 13, n === 0 ? 'Semibold' : 'Regular', { lineHeight: 20 });
        if (n === 0) addIcon(item.id, 'Selected mark', '*', 208, 2, 22, theme, 'accent');
      });
    }
  });
}

function addStateComponents(board, theme, xs, y) {
  const specs = [
    { name: 'PageTabs', source: 'src/ui/controls.rs :: PageTabs + PageTab', css: { class: '.page-tabs', radius: theme.radius } },
    { name: 'SegmentedControl', source: 'src/ui/controls.rs :: SegmentedControl', css: { class: '.setting-segments', radius: theme.radius } },
    { name: 'Switch', source: 'src/ui/controls.rs :: Switch', css: { class: '.setting-switch', width: theme.key === 'winui' ? 40 : 34, height: 20 } },
    { name: 'Checkbox', source: 'src/ui/controls.rs :: Checkbox', css: { class: '.setting-checkbox', size: 15 } },
  ];
  specs.forEach((spec, i) => {
    const { specimen } = componentRoot(board, spec, theme, xs[i], y, 340, 166);
    if (i === 0) {
      const tabs = addFrame(specimen.id, 'Page tabs', 16, 26, 278, 40, theme, { fillToken: theme.key === 'classic' ? 'control' : 'surface', radius: theme.radius, strokeToken: 'border' });
      [['\u6982\u89C8', true], ['\u8BBE\u7F6E', false], ['\u8D44\u6E90', false]].forEach(([label, selected], n) => {
        const tab = addFrame(tabs.id, `Tab ${n + 1}`, 6 + n * 82, 4, 80, 32, theme, { fillToken: selected ? 'subtle' : 'surface', radius: theme.radius, stroke: false });
        addText(tab.id, 'Tab label', label, 4, 6, 72, 20, theme, selected ? 'text' : 'secondary', 13, 'Regular', { alignH: 'center', alignV: 'middle', lineHeight: 20 });
        if (selected) addRect(tab.id, 'Selected indicator', 10, 29, 60, 2, theme, 'accent', { stroke: false, radius: 1 });
      });
    }
    if (i === 1) {
      const segments = addFrame(specimen.id, 'Segments', 16, 26, 278, 40, theme, { fillToken: theme.key === 'classic' ? 'control' : 'surface', radius: Math.max(theme.radius, 6), strokeToken: 'border' });
      ['\u81EA\u52A8', '\u624B\u52A8', '\u5173\u95ED'].forEach((label, n) => {
        const seg = addFrame(segments.id, `Segment ${n + 1}`, 4 + n * 90, 4, 86, 32, theme, { fillToken: n === 0 ? 'accent' : 'surface', radius: Math.max(4, theme.radius), stroke: false });
        addText(seg.id, 'Segment label', label, 4, 6, 78, 20, theme, n === 0 ? 'themeForeground' : 'secondary', 12, 'Regular', { alignH: 'center', alignV: 'middle', lineHeight: 20 });
      });
    }
    if (i === 2) {
      addText(specimen.id, 'Off label', '\u5173\u95ED', 16, 16, 60, 20, theme, 'secondary', 12, 'Regular', { lineHeight: 20 });
      const off = addFrame(specimen.id, 'Switch off', 90, 12, theme.key === 'winui' ? 40 : 34, 20, theme, { fillToken: 'control', radius: 10, strokeToken: 'border' });
      addRect(off.id, 'Off thumb', 3, 3, 14, 14, theme, 'muted', { stroke: false, radius: 7 });
      addText(specimen.id, 'On label', '\u5F00\u542F', 160, 16, 60, 20, theme, 'secondary', 12, 'Regular', { lineHeight: 20 });
      const onWidth = theme.key === 'winui' ? 40 : 34;
      const on = addFrame(specimen.id, 'Switch on', 232, 12, onWidth, 20, theme, { fillToken: 'accent', radius: 10, stroke: false });
      addRect(on.id, 'On thumb', onWidth - 17, 3, 14, 14, theme, 'themeForeground', { stroke: false, radius: 7 });
    }
    if (i === 3) [false, true].forEach((checked, n) => {
      const row = addFrame(specimen.id, checked ? 'Checked option' : 'Unchecked option', 16, 15 + n * 38, 250, 28, theme, { fillToken: 'surface', radius: 4, stroke: false });
      const box = addFrame(row.id, 'Checkbox box', 4, 5, 15, 15, theme, { fillToken: checked ? 'accent' : 'control', radius: 3, strokeToken: checked ? 'accent' : 'border' });
      if (checked) addText(box.id, 'Check mark', '*', 0, -2, 15, 15, theme, 'themeForeground', 12, 'Bold', { alignH: 'center', alignV: 'middle', lineHeight: 15 });
      addText(row.id, 'Option label', checked ? '\u542F\u7528\u5FEB\u901F\u6E38\u620F' : '\u542F\u52A8\u65F6\u68C0\u67E5\u66F4\u65B0', 28, 3, 210, 20, theme, 'text', 12, 'Regular', { lineHeight: 20 });
    });
  });
}

function addFeedbackComponents(board, theme, xs, y) {
  const specs = [
    { name: 'Progress', source: 'src/ui/controls.rs :: Progress', css: { class: '.progress-box', radius: theme.radius } },
    { name: 'Pagination', source: 'src/ui/controls.rs :: Pagination', css: { class: '.pagination', height: 34 } },
    { name: 'Panel / Row', source: 'src/ui/controls.rs + page modules :: row pattern', css: { class: '.row', minHeight: theme.key === 'winui' ? 64 : 72 } },
    { name: 'Toast', source: 'src/ui.rs :: Notice toast', css: { class: '.toast', radius: theme.radius } },
  ];
  specs.forEach((spec, i) => {
    const { specimen } = componentRoot(board, spec, theme, xs[i], y, 340, 166);
    if (i === 0) {
      addText(specimen.id, 'Progress label', '\u6B63\u5728\u4E0B\u8F7D Fabric API', 16, 13, 220, 18, theme, 'muted', 12, 'Regular', { lineHeight: 18 });
      addText(specimen.id, 'Progress value', '68%', 254, 13, 45, 18, theme, 'text', 12, 'Semibold', { alignH: 'right', lineHeight: 18 });
      const track = addFrame(specimen.id, 'Progress track', 16, 43, 278, 8, theme, { fillToken: 'subtle', radius: 4, stroke: false });
      addRect(track.id, 'Progress fill', 0, 0, 189, 8, theme, 'accent', { stroke: false, radius: 4 });
    }
    if (i === 1) {
      addIcon(specimen.id, 'Previous', '<', 20, 20, 26, theme, 'icon');
      const page = addFrame(specimen.id, 'Current page', 92, 17, 94, 34, theme, { fillToken: 'control', radius: theme.radius, strokeToken: 'border' });
      addText(page.id, 'Page text', '2 / 8', 0, 6, 94, 20, theme, 'text', 13, 'Regular', { alignH: 'center', alignV: 'middle', lineHeight: 20 });
      addIcon(specimen.id, 'Next', '>', 232, 20, 26, theme, 'accent');
    }
    if (i === 2) {
      const tile = addFrame(specimen.id, 'Row', 12, 12, 300, 74, theme, { fillToken: 'surface', radius: theme.radius, strokeToken: 'border' });
      const iconBox = addFrame(tile.id, 'Row icon', 12, 17, 40, 40, theme, { fillToken: 'subtle', radius: Math.max(4, theme.radius), stroke: false });
      addIcon(iconBox.id, 'Instance icon', '#', 0, 0, 40, theme, 'accent');
      addText(tile.id, 'Row title', 'Minecraft 1.21.1', 68, 14, 160, 20, theme, 'text', 13, 'Semibold', { lineHeight: 20 });
      addText(tile.id, 'Row description', 'Fabric / \u6700\u8FD1\u4F7F\u7528', 68, 38, 160, 18, theme, 'muted', 11, 'Regular', { lineHeight: 18 });
      addIcon(tile.id, 'Row action', '>', 260, 25, 24, theme, 'icon');
    }
    if (i === 3) {
      const toast = addFrame(specimen.id, 'Toast surface', 12, 12, 300, 74, theme, { fillToken: 'card', radius: Math.max(theme.radius, 8), strokeToken: 'border' });
      addIcon(toast.id, 'Toast icon', '*', 14, 23, 26, theme, 'accent');
      addText(toast.id, 'Toast title', '\u4FDD\u5B58\u6210\u529F', 52, 16, 185, 20, theme, 'text', 13, 'Semibold', { lineHeight: 20 });
      addText(toast.id, 'Toast detail', '\u8BBE\u7F6E\u5DF2\u5E94\u7528\u5230\u542F\u52A8\u5668', 52, 40, 185, 18, theme, 'muted', 11, 'Regular', { lineHeight: 18 });
      addIcon(toast.id, 'Close', 'x', 264, 25, 24, theme, 'icon');
    }
  });
}

function addDialogComponents(board, theme, xs, y) {
  const specs = [
    { name: 'Popconfirm', source: 'src/ui/controls.rs :: Popconfirm', css: { class: '.popconfirm', radius: theme.radius } },
    { name: 'ConfirmDialog', source: 'src/ui/controls.rs :: ConfirmDialog + Modal', css: { class: '.resource-install-dialog', radius: theme.radius } },
    { name: 'Empty State', source: 'src/ui + page modules :: empty pattern', css: { class: '.empty', radius: theme.radius } },
    { name: 'Loading / Spinner', source: 'assets/launcher.css :: spinner + progress', css: { class: '.spinner', radius: 999 } },
  ];
  specs.forEach((spec, i) => {
    const { specimen } = componentRoot(board, spec, theme, xs[i], y, 340, 220);
    if (i === 0) {
      const pop = addFrame(specimen.id, 'Popconfirm surface', 12, 8, 300, 116, theme, { fillToken: 'card', radius: Math.max(theme.radius, 8), strokeToken: 'border' });
      addText(pop.id, 'Message', '\u786E\u8BA4\u79FB\u9664\u8FD9\u4E2A\u5B9E\u4F8B\uFF1F', 14, 14, 270, 20, theme, 'text', 13, 'Regular', { lineHeight: 20 });
      addButton(pop.id, 'Cancel', 132, 66, 70, '\u53D6\u6D88', theme, 'secondary');
      addButton(pop.id, 'Confirm', 210, 66, 76, '\u79FB\u9664', theme, 'primary');
    }
    if (i === 1) {
      const dialog = addFrame(specimen.id, 'Dialog surface', 12, 0, 300, 164, theme, { fillToken: 'card', radius: Math.max(theme.radius, 8), strokeToken: 'border' });
      addText(dialog.id, 'Dialog title', '\u5220\u9664\u6E38\u620F\u5B9E\u4F8B', 16, 14, 260, 22, theme, 'text', 15, 'Semibold', { lineHeight: 22 });
      addText(dialog.id, 'Dialog description', '\u6B64\u64CD\u4F5C\u4F1A\u79FB\u9664\u5B9E\u4F8B\u6587\u4EF6\uFF0C\u4F46\u4E0D\u4F1A\u5F71\u54CD\u5176\u4ED6\u76EE\u5F55\u3002', 16, 42, 260, 38, theme, 'muted', 11, 'Regular', { lineHeight: 17 });
      addButton(dialog.id, 'Dialog cancel', 136, 112, 70, '\u53D6\u6D88', theme, 'secondary');
      addButton(dialog.id, 'Dialog confirm', 214, 112, 72, '\u5220\u9664', theme, 'danger');
    }
    if (i === 2) {
      addIcon(specimen.id, 'Empty icon', '[]', 18, 14, 38, theme, 'accent');
      addText(specimen.id, 'Empty title', '\u6CA1\u6709\u627E\u5230\u7248\u672C', 70, 16, 190, 20, theme, 'text', 14, 'Semibold', { lineHeight: 20 });
      addText(specimen.id, 'Empty description', '\u8C03\u6574\u7B5B\u9009\u6761\u4EF6\u540E\u91CD\u8BD5', 70, 42, 190, 18, theme, 'muted', 11, 'Regular', { lineHeight: 18 });
      addButton(specimen.id, 'Empty action', 70, 74, 128, '\u6E05\u9664\u7B5B\u9009', theme, 'secondary');
    }
    if (i === 3) {
      const spinner = addFrame(specimen.id, 'Spinner', 18, 18, 38, 38, theme, { fillToken: 'control', radius: 19, strokeToken: 'border' });
      addRect(spinner.id, 'Spinner arc', 5, 5, 28, 28, theme, 'accent', { stroke: false, radius: 14 });
      addRect(spinner.id, 'Spinner cutout', 10, 10, 18, 18, theme, 'control', { stroke: false, radius: 9 });
      addText(specimen.id, 'Loading label', '\u6B63\u5728\u8BFB\u53D6\u6570\u636E...', 72, 26, 180, 20, theme, 'muted', 12, 'Regular', { lineHeight: 20 });
    }
  });
}

function addNavigationComponent(board, theme, y) {
  const spec = {
    name: 'Navigation / Shell',
    source: theme.key === 'classic' ? 'src/ui.rs :: Classic shell' : theme.key === 'linear' ? 'src/ui/linear.rs :: Shell' : 'src/ui/winui.rs :: Shell',
    role: 'theme shell and navigation', css: { theme: theme.sourceTheme, titlebar: theme.key === 'linear' ? 38 : theme.key === 'winui' ? 48 : 64 },
  };
  const { root, specimen } = componentRoot(board, spec, theme, 48, y, 1464, 258, { specimenY: 60, radius: Math.max(8, theme.radius) });
  if (theme.key === 'classic') {
    const top = addFrame(specimen.id, 'Classic topbar', 0, 0, 1436, 58, theme, { fillToken: 'control', radius: 8, strokeToken: 'border' });
    addIcon(top.id, 'Brand mark', '#', 16, 17, 24, theme, 'accent');
    addText(top.id, 'Brand', 'Light Craft Launcher', 48, 15, 210, 28, theme, 'text', 18, 'Bold', { lineHeight: 28 });
    ['H', 'G', 'D', 'S'].forEach((glyph, i) => {
      const nav = addFrame(top.id, `Nav item ${i + 1}`, 860 + i * 44, 10, 36, 36, theme, { fillToken: i === 0 ? 'subtle' : 'control', radius: 8, stroke: false });
      addIcon(nav.id, 'Nav icon', glyph, 0, 0, 36, theme, i === 0 ? 'active' : 'icon');
    });
    addButton(top.id, 'Launch action', 1080, 11, 120, '\u542F\u52A8\u6E38\u620F', theme, 'primary');
    addIcon(top.id, 'Window close', 'x', 1384, 16, 24, theme, 'icon');
  } else if (theme.key === 'linear') {
    const titlebar = addFrame(specimen.id, 'Linear titlebar', 0, 0, 1436, 38, theme, { fillToken: 'surface', radius: 0, strokeToken: 'border' });
    addIcon(titlebar.id, 'Brand mark', '#', 18, 9, 20, theme, 'accent');
    addText(titlebar.id, 'Brand', 'Light Craft Launcher', 46, 7, 180, 22, theme, 'text', 13, 'Semibold', { lineHeight: 22 });
    addIcon(titlebar.id, 'Back', '<', 650, 7, 24, theme, 'icon'); addIcon(titlebar.id, 'Forward', '>', 682, 7, 24, theme, 'icon');
    const side = addFrame(specimen.id, 'Linear sidebar', 0, 38, 220, 178, theme, { fillToken: 'surface', radius: 0, strokeToken: 'border' });
    addText(side.id, 'Section', '\u5DE5\u4F5C\u533A', 18, 14, 150, 18, theme, 'muted', 11, 'Semibold', { lineHeight: 18 });
    ['H  \u9996\u9875', 'G  \u5B9E\u4F8B\u5E93', 'D  \u4E0B\u8F7D'].forEach((label, i) => {
      const item = addFrame(side.id, `Sidebar item ${i + 1}`, 10, 38 + i * 38, 198, 32, theme, { fillToken: i === 0 ? 'subtle' : 'surface', radius: 6, stroke: false });
      addText(item.id, 'Sidebar label', label, 12, 6, 170, 20, theme, i === 0 ? 'text' : 'secondary', 12, i === 0 ? 'Semibold' : 'Regular', { lineHeight: 20 });
    });
    const content = addFrame(specimen.id, 'Linear content', 220, 38, 1216, 178, theme, { fillToken: 'bg', radius: 0, stroke: false });
    addText(content.id, 'Page heading', '\u5FEB\u901F\u542F\u52A8', 28, 24, 260, 30, theme, 'text', 24, 'Semibold', { lineHeight: 30 });
    addText(content.id, 'Page description', '\u9009\u62E9\u4E00\u4E2A\u5B9E\u4F8B\u5F00\u59CB\u6E38\u620F', 28, 58, 260, 20, theme, 'muted', 12, 'Regular', { lineHeight: 20 });
    addButton(content.id, 'Content action', 980, 24, 132, '\u542F\u52A8\u6E38\u620F', theme, 'primary');
  } else {
    const titlebar = addFrame(specimen.id, 'WinUI titlebar', 0, 0, 1436, 42, theme, { fillToken: 'surface', radius: 0, strokeToken: 'border' });
    addIcon(titlebar.id, 'Back', '<', 12, 9, 24, theme, 'icon'); addIcon(titlebar.id, 'Pane toggle', '=', 46, 10, 20, theme, 'icon');
    addText(titlebar.id, 'Brand', 'Light Craft Launcher', 82, 9, 220, 22, theme, 'text', 14, 'Semibold', { lineHeight: 22 }); addIcon(titlebar.id, 'Window close', 'x', 1392, 9, 24, theme, 'icon');
    const pane = addFrame(specimen.id, 'WinUI navigation pane', 0, 42, 216, 174, theme, { fillToken: 'surface', radius: 0, strokeToken: 'border' });
    ['H  \u9996\u9875', 'G  \u5B9E\u4F8B\u5E93', 'D  \u4E0B\u8F7D', 'S  \u8BBE\u7F6E'].forEach((label, i) => {
      const item = addFrame(pane.id, `Pane item ${i + 1}`, 8, 12 + i * 36, 200, 30, theme, { fillToken: i === 0 ? 'subtle' : 'surface', radius: 4, stroke: false });
      addText(item.id, 'Pane label', label, 12, 5, 178, 20, theme, i === 0 ? 'text' : 'secondary', 13, 'Regular', { lineHeight: 20 });
    });
    const content = addFrame(specimen.id, 'WinUI content', 216, 42, 1220, 174, theme, { fillToken: 'bg', radius: 0, stroke: false });
    addText(content.id, 'Page heading', '\u5FEB\u901F\u542F\u52A8', 28, 24, 240, 26, theme, 'text', 22, 'Semibold', { lineHeight: 26 });
    addText(content.id, 'Page description', '\u9009\u62E9\u4E00\u4E2A\u5B9E\u4F8B\u5F00\u59CB\u6E38\u620F', 28, 56, 240, 20, theme, 'muted', 13, 'Regular', { lineHeight: 20 });
    addButton(content.id, 'Content action', 1010, 24, 132, '\u542F\u52A8\u6E38\u620F', theme, 'primary');
  }
  return root;
}

function addBoard(page, theme, x = 0, y = 0) {
  const board = addFrame(page, `${theme.label} / Components`, x, y, 1560, 1400, theme, { fillToken: 'bg', radius: 0, stroke: false, pluginData: { 'mcl/source': 'Current LCL Dioxus component sources', 'mcl/theme': theme.sourceTheme, 'mcl/mode': theme.mode, 'mcl/viewport': '1560x1400', 'mcl/editable-components': 'true' } });
  addText(board.id, 'Page title', `LCL / Components / ${theme.label}`, 48, 30, 620, 34, theme, 'text', 26, 'Semibold', { lineHeight: 34 });
  addText(board.id, 'Page subtitle', 'Editable component masters extracted from current LCL sources', 48, 70, 620, 22, theme, 'muted', 12, 'Regular', { lineHeight: 22 });
  const badge = addFrame(board.id, 'Theme badge', 1260, 34, 240, 36, theme, { fillToken: 'subtle', radius: Math.max(4, theme.radius), strokeToken: 'border' });
  addText(badge.id, 'Theme name', theme.label, 12, 7, 216, 22, theme, 'accent', 12, 'Semibold', { alignH: 'center', alignV: 'middle', lineHeight: 22 });
  [['BG', 'bg'], ['Surface', 'surface'], ['Control', 'control'], ['Border', 'border'], ['Text', 'text'], ['Accent', 'accent']].forEach(([label, token], i) => {
    const x = 48 + i * 142;
    addRect(board.id, `Token swatch ${label}`, x, 108, 22, 22, theme, token, { strokeToken: token === 'border' ? 'strongBorder' : 'border', strokeColor: theme.border, radius: 5, bind: Boolean(variableId(theme, token)) });
    addText(board.id, `Token label ${label}`, label, x + 30, 109, 96, 20, theme, 'muted', 11, 'Regular', { lineHeight: 20 });
  });
  const xs = [48, 418, 788, 1158];
  addStandardComponents(board.id, theme, xs, 160); addFormComponents(board.id, theme, xs, 322); addStateComponents(board.id, theme, xs, 510); addFeedbackComponents(board.id, theme, xs, 698); addDialogComponents(board.id, theme, xs, 886); addNavigationComponent(board.id, theme, 1110);
  return board;
}

function addPage(name, themeKey) {
  const theme = palette[themeKey];
  const page = addNode('page', name, null, 0, 0, 0, 0, { background: color(theme.bg), plugin_data: { 'mcl/page-kind': 'component-library', 'mcl/theme': theme.sourceTheme, 'mcl/mode': theme.mode, 'mcl/source': 'src/ui/controls.rs, src/ui/controls/picker.rs, src/ui/linear.rs, src/ui/winui.rs' } });
  doc.pages.push(page.id); if (doc.pages.length === 1) doc.current_page = page.id;
  addBoard(page.id, theme); return page;
}

addPage('01 / Default / Components', 'classic');
addPage('02 / Linear / Components', 'linear');
const winuiPage = addNode('page', '03 / WinUI / Components', null, 0, 0, 0, 0, { background: color(palette['winui-light'].bg), plugin_data: { 'mcl/page-kind': 'component-library', 'mcl/theme': 'winui', 'mcl/modes': 'light,dark', 'mcl/source': 'src/ui/controls.rs, src/ui/controls/picker.rs, src/ui/winui.rs' } });
doc.pages.push(winuiPage.id); addBoard(winuiPage.id, palette['winui-light']); addBoard(winuiPage.id, palette['winui-dark'], 1600);

const outputPath = path.join(root, 'component.figcraft');
const outputZip = zipSync({ 'document.json': strToU8(JSON.stringify(doc)) }, { level: 6 });
fs.writeFileSync(outputPath, outputZip);
console.log(JSON.stringify({ outputPath, pages: doc.pages.length, nodes: Object.keys(doc.nodes).length, components: Object.values(doc.nodes).filter(x => x.type === 'component').length, editableText: Object.values(doc.nodes).filter(x => x.type === 'text').length, styles: doc.styles.length, variables: doc.variables.variables.length, bytes: outputZip.length }, null, 2));
