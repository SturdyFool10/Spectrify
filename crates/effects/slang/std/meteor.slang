//! name Meteor
//! description A bright head racing across the canvas, leaving a trail that fades on its own. The trail is per-LED memory, so it follows the head anywhere on the canvas.
//! state
//! param color color 0.6 0.9 1
//! param background color 0 0 0.02
//! param speed float 0.35 -3 3 "Passes per second"
//! param width float 0.04 0.005 0.5 "Head size (fraction of the canvas)"
//! param decay float 2.5 0.2 12 "How fast the trail fades (per second)"
//! param angle float 0 0 360
float4 effect(Sample s, inout float4 state)
{
    float head = frac(time() * p_speed());
    // shortest distance to the head, wrapping round the canvas
    float d = abs(frac(along(s, p_angle()) - head + 0.5) - 0.5);
    float lit = saturate(1.0 - d / p_width());
    state.x = max(state.x * exp(-p_decay() * deltaTime()), lit);
    return float4(lerp(p_background(), p_color(), state.x), 1.0);
}
