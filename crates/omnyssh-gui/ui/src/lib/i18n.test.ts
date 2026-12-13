import { describe, expect, it } from 'vitest';
import { dictionary, translate } from './i18n';

describe('i18n', () => {
  it('has the same keys in every language', () => {
    const enKeys = Object.keys(dictionary.en).sort();
    const zhKeys = Object.keys(dictionary.zh).sort();
    expect(zhKeys).toEqual(enKeys);
  });

  it('translates a known key per language', () => {
    expect(translate('en', 'nav.dashboard')).toBe('Dashboard');
    expect(translate('zh', 'nav.dashboard')).toBe('仪表盘');
  });

  it('never returns an empty string', () => {
    for (const key of Object.keys(dictionary.en) as (keyof typeof dictionary.en)[]) {
      expect(translate('en', key).length).toBeGreaterThan(0);
      expect(translate('zh', key).length).toBeGreaterThan(0);
    }
  });
});
