import { create } from '@bufbuild/protobuf'
import { CustomColorSchemeTokensSchema, type CustomColorSchemeTokens } from '@/gen/wormation/v1/system_pb'

export const presets: Record<string, CustomColorSchemeTokens> = {
  'default-light': create(CustomColorSchemeTokensSchema, {
    background: '#ffffff', card: '#ffffff', foreground: '#0a0a0a',
    muted: '#f5f5f5', mutedForeground: '#737373', border: '#e5e5e5',
    primary: '#009956', primaryForeground: '#fafafa', controlBorder: '#e5e5e5',
    secondaryAccent: '#009956', destructive: '#e7000b', success: '#0fa44d',
    info: '#127eee', warning: '#eb9b00', literal: '#9832ae',
    secondaryForeground: '#171717',
  }),
  'default-dark': create(CustomColorSchemeTokensSchema, {
    background: '#0a0a0a', card: '#171717', foreground: '#fafafa',
    muted: '#262626', mutedForeground: '#a1a1a1', border: '#222222',
    primary: '#3bb974', primaryForeground: '#0a0a0a', controlBorder: '#2e2e2e',
    secondaryAccent: '#3bb974', destructive: '#ff6467', success: '#3fc168',
    info: '#59a0f9', warning: '#f5ae39', literal: '#db90ec',
    secondaryForeground: '#fafafa',
  }),
  'catppuccin-latte': create(CustomColorSchemeTokensSchema, {
    background: '#eff1f5', card: '#fafbfe', foreground: '#4c4f69',
    muted: '#e6e9ef', mutedForeground: '#5c5f77', border: '#acb0be',
    primary: '#7627d6', primaryForeground: '#ffffff', controlBorder: '#777a90',
    secondaryAccent: '#a33b85', destructive: '#bc1035', success: '#326e25',
    info: '#1d50bd', warning: '#80500f', literal: '#7627d6',
  }),
  'catppuccin-frappe': create(CustomColorSchemeTokensSchema, {
    background: '#303446', card: '#3a3e52', foreground: '#c6d0f5',
    muted: '#414559', mutedForeground: '#b5bfe2', border: '#626880',
    primary: '#ca9ee6', primaryForeground: '#232634', controlBorder: '#949cbb',
    secondaryAccent: '#f4b8e4', destructive: '#ffabb0', success: '#a6d189',
    info: '#99d1db', warning: '#e5c890', literal: '#ca9ee6',
  }),
  'catppuccin-macchiato': create(CustomColorSchemeTokensSchema, {
    background: '#24273a', card: '#30344a', foreground: '#cad3f5',
    muted: '#363a4f', mutedForeground: '#b8c0e0', border: '#5b6078',
    primary: '#c6a0f6', primaryForeground: '#181926', controlBorder: '#8087a2',
    secondaryAccent: '#f5bde6', destructive: '#fda4b2', success: '#a6da95',
    info: '#91d7e3', warning: '#eed49f', literal: '#c6a0f6',
  }),
  'catppuccin-mocha': create(CustomColorSchemeTokensSchema, {
    background: '#1e1e2e', card: '#29293d', foreground: '#cdd6f4',
    muted: '#313244', mutedForeground: '#bac2de', border: '#585b70',
    primary: '#cba6f7', primaryForeground: '#11111b', controlBorder: '#7f849c',
    secondaryAccent: '#f5c2e7', destructive: '#f38ba8', success: '#a6e3a1',
    info: '#89dceb', warning: '#f9e2af', literal: '#cba6f7',
  }),
  'modern-pulse-light': create(CustomColorSchemeTokensSchema, {
    background: '#ffffff', card: '#fff8f4', foreground: '#332f49',
    muted: '#f5f1f8', mutedForeground: '#57516d', border: '#e2d9e8',
    primary: '#4c26b7', primaryForeground: '#ffffff', controlBorder: '#81748e',
    secondaryAccent: '#ff5757', destructive: '#a62146', success: '#176344',
    info: '#204e9d', warning: '#734401', literal: '#5b318f',
    secondary: '#ffede2',
  }),
  'modern-pulse-dark': create(CustomColorSchemeTokensSchema, {
    background: '#252137', card: '#332f49', foreground: '#f7f4ff',
    muted: '#3e3854', mutedForeground: '#d3cae5', border: '#5b5271',
    primary: '#ff8888', primaryForeground: '#20182d', controlBorder: '#9083ab',
    secondaryAccent: '#ffccaa', destructive: '#ffc0d0', success: '#abf3c8',
    info: '#b6deff', warning: '#ffe294', literal: '#e5ceff',
    primaryText: '#ffa3a3', ring: '#ffccaa', secondary: '#43384e',
    secondaryForeground: '#ffccaa', appHeader: '#332f49',
  }),
  'solarized-light': create(CustomColorSchemeTokensSchema, {
    background: '#fdf6e3', card: '#fffbef', foreground: '#394d54',
    muted: '#eee8d5', mutedForeground: '#4d6067', border: '#b7b2a1',
    primary: '#1762a0', primaryForeground: '#ffffff', controlBorder: '#7d827a',
    secondaryAccent: '#aa296f', destructive: '#ae2022', success: '#506507',
    info: '#1762a0', warning: '#795c05', literal: '#5655a5',
  }),
  'solarized-dark': create(CustomColorSchemeTokensSchema, {
    background: '#002b36', card: '#073642', foreground: '#eee8d5',
    muted: '#10414c', mutedForeground: '#abb9b8', border: '#40616b',
    primary: '#68b7f0', primaryForeground: '#00212a', controlBorder: '#708b91',
    secondaryAccent: '#f59ccc', destructive: '#ff9897', success: '#b1c74a',
    info: '#68b7f0', warning: '#e5bc59', literal: '#b1adf0',
  }),
  'tokyo-night-day': create(CustomColorSchemeTokensSchema, {
    background: '#e1e2e7', card: '#f0f1f5', foreground: '#242a43',
    muted: '#d3d7e3', mutedForeground: '#4c587e', border: '#a1a6c5',
    primary: '#2d50a4', primaryForeground: '#ffffff', controlBorder: '#777f9e',
    secondaryAccent: '#883b90', destructive: '#a81748', success: '#405c28',
    info: '#2652a8', warning: '#755423', literal: '#6444a0',
  }),
  'tokyo-night-night': create(CustomColorSchemeTokensSchema, {
    background: '#1a1b26', card: '#24283b', foreground: '#c0caf5',
    muted: '#2f354c', mutedForeground: '#a9b1d6', border: '#414868',
    primary: '#7aa2f7', primaryForeground: '#16161e', controlBorder: '#67739c',
    secondaryAccent: '#f0a3dd', destructive: '#ff899d', success: '#9ece6a',
    info: '#7dcfff', warning: '#e0af68', literal: '#bb9af7',
  }),
  'wormatia-light': create(CustomColorSchemeTokensSchema, {
    background: '#f3f0ee', card: '#ffffff', foreground: '#1b1719',
    muted: '#f7f4f2', mutedForeground: '#5c5457', border: '#e3dcd9',
    primary: '#e2001a', primaryForeground: '#ffffff', controlBorder: '#887d80',
    secondaryAccent: '#e2001a', destructive: '#9b193d', success: '#1b7134',
    info: '#275894', warning: '#795200', literal: '#6f416e',
    primaryText: '#c10016', ring: '#a8000f', secondary: '#ece7e4',
    appHeader: '#ffffff',
  }),
  'wormatia-dark': create(CustomColorSchemeTokensSchema, {
    background: '#0f0d10', card: '#19161a', foreground: '#ece6e7',
    muted: '#221e23', mutedForeground: '#aaa1a4', border: '#362f35',
    primary: '#ff5a6a', primaryForeground: '#121014', controlBorder: '#81757d',
    secondaryAccent: '#ff5a6a', destructive: '#ffb1c2', success: '#83ca95',
    info: '#9ec8ff', warning: '#ffd400', literal: '#dda9da',
    ring: '#ffd400', secondary: '#2c272d', appHeader: '#121014',
  }),
 }

function luminance(color: string) {
  function linear(offset: number) {
    const c = parseInt(color.slice(offset, offset + 2), 16) / 255
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
  }
  return linear(1) * 0.2126 + linear(3) * 0.7152 + linear(5) * 0.0722
}

export function contrastRatio(a: string, b: string) {
  const x = luminance(a), y = luminance(b)
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05)
}

export function suggestContrastingForeground(bg: string) {
  return contrastRatio('#ffffff', bg) > contrastRatio('#000000', bg) ? '#ffffff' : '#000000'
}

export function evaluateSchemeContrast(t: CustomColorSchemeTokens) {
  function pair(label: string, fg: string, bg: string, target = 4.5) {
    const ratio = contrastRatio(fg, bg)
    return { label, ratio, pass: ratio >= target }
  }
  const header = t.appHeader ?? t.background
  return [
    pair('Text / Background', t.foreground, t.background),
    pair('Text / Card', t.foreground, t.card),
    pair('Muted / Background', t.mutedForeground, t.background),
    pair('Muted / Muted surface', t.mutedForeground, t.muted),
    pair('Text / Header bar', t.foreground, header),
    pair('Muted / Header bar', t.mutedForeground, header),
    pair('Text / Primary', t.primaryForeground, t.primary),
    pair('Link / Background', t.primaryText ?? t.primary, t.background),
    pair('Link / Card', t.primaryText ?? t.primary, t.card),
    pair('Control border / Background', t.controlBorder, t.background, 3),
    ...(['success', 'info', 'warning', 'destructive'] as const).map(key => pair(`${key} / Card`, t[key], t.card)),
  ]
}
