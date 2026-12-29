//! name Lightning
//! description Flashes of white-blue light with forked afterglow, at random moments.
//! param color color 0.75 0.85 1
//! param background color 0.01 0.0 0.04
//! param rate float 0.5 0.05 4 "Strikes per second, on average"
//! param flicker float 0.6 0 1 "How much each strike stutters"
float4 effect(Sample s)
{
    float t = time() * p_rate() * 4.0;
    int slot = int(floor(t));
    FP_PRECISE float f = t - floor(t);
    float strike = hashCell(slot, 0, 7) < 0.25 ? 1.0 : 0.0;
    float envelope = exp(-f * 9.0) * (1.0 - p_flicker() * 0.5 * (0.5 + 0.5 * sin(f * 90.0)));
    float where = hashCell(slot, 1, 8);
    float reach = saturate(1.0 - abs(s.uv.x - where) * 1.4);
    float v = strike * envelope * (0.35 + 0.65 * reach);
    return float4(saturate(lerp(p_background(), p_color(), v)), 1.0);
}
