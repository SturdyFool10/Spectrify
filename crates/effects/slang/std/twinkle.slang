//! name Twinkle
//! description Random sparks that flare and fade, like stars.
//! param color color 1 0.95 0.8
//! param background color 0 0 0.02
//! param rainbow bool false "Random hue per spark"
//! param density float 0.25 0 1 "Chance that a spot sparks each cycle"
//! param speed float 0.8 0.1 6 "Cycles per second"
float4 effect(Sample s)
{
    // Per-LED randomness from integers only (LED index and the coarse cell it sits in), so every runtime agrees.
    int cx = int(floor(s.pos.x * 0.5 + 0.37));
    int cy = int(floor(s.pos.y * 0.5 + 0.11));
    uint seed = hashU(s.index * 2654435761u ^ uint(cx) * 73856093u ^ uint(cy) * 19349663u);
    float offset = float(seed & 65535u) / 65535.0;
    float t = time() * p_speed() + offset;
    float cyc = floor(t);
    FP_PRECISE float phase = t - cyc;  // precise: see vnoise in the prelude
    uint r = hashU(seed ^ uint(int(cyc)) * 83492791u);
    float roll = float(r & 65535u) / 65535.0;
    float on = roll < p_density() ? 1.0 : 0.0;
    float v = on * pow(1.0 - phase, 3.0);
    float3 c = p_rainbow() ? hsv(float((r >> 16u) & 65535u) / 65535.0, 0.8, 1.0) : p_color();
    return float4(lerp(p_background(), c, v), 1.0);
}
