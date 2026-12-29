//! name Sound trails
//! description The spectrum along the canvas with peak hold: each spot jumps to the loudness and falls back slowly.
//! audio
//! state
//! param gain float 1.3 0.2 4
//! param decay float 1.2 0.2 8 "How fast peaks fall (per second)"
//! param angle float 0 0 360 "Direction the spectrum runs along"
float4 effect(Sample s, inout float4 state)
{
    float x = saturate(along(s, p_angle()));
    float v = saturate(bandAt(x) * p_gain());
    state.x = max(state.x * exp(-p_decay() * deltaTime()), v);
    return float4(hsv(0.66 * (1.0 - x), 1.0, state.x), 1.0);
}
