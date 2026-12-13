import { describe, expect, it } from 'vitest';
import {
  AGENT_DEFAULT_WIDTH,
  AGENT_MAX_WIDTH,
  AGENT_MIN_WIDTH,
  clampAgentWidth
} from './agentWidth';

describe('clampAgentWidth', () => {
  it('keeps a width inside the range', () => {
    expect(clampAgentWidth(420)).toBe(420);
  });

  it('clamps to the minimum and maximum', () => {
    expect(clampAgentWidth(10)).toBe(AGENT_MIN_WIDTH);
    expect(clampAgentWidth(5000)).toBe(AGENT_MAX_WIDTH);
  });

  it('falls back to the default for garbage', () => {
    expect(clampAgentWidth(Number.NaN)).toBe(AGENT_DEFAULT_WIDTH);
    expect(clampAgentWidth('wide')).toBe(AGENT_DEFAULT_WIDTH);
    expect(clampAgentWidth(undefined)).toBe(AGENT_DEFAULT_WIDTH);
  });

  it('rounds fractional drags', () => {
    expect(clampAgentWidth(400.6)).toBe(401);
  });
});
