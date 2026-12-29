//! name Strobe
//! description Hard on/off flashing.
//! param color color 1 1 1
//! param rate float 8 0.5 30 "Flashes per second"
//! param duty float 0.5 0.05 0.95 "Fraction of each cycle that is lit"
float4 effect(Sample s)
{
    float on = frac(time() * p_rate()) < p_duty() ? 1.0 : 0.0;
    return float4(p_color() * on, 1.0);
}
