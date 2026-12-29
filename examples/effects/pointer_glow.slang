//! name Pointer glow
//! description A soft glow that follows the mouse pointer over the editor's canvas, with a ring that pulses while the button is held. Shows the shadertoy-style inputs: pointer(), date(), centered().
//! param color color 1 0.55 0.15 "Glow colour"
//! param size float 6 0.5 40 "Glow radius in canvas units"
//! param clock bool true "Tint the background by the time of day"
float4 effect(Sample s)
{
    // the pointer is in canvas units, like s.pos, so the distance between them is a distance on the canvas whatever the LED count
    float d = length(s.pos - pointer());
    float glow = pointerPresent() * exp(-d * d / (p_size() * p_size()));
    float ring = pointerDown() * fillSdf(abs(d - p_size() * (0.6 + 0.4 * sin(time() * 6.0))) - 0.4, 0.5);
    // `date().w` is seconds since midnight: a slow day-long hue drift as the backdrop
    float3 back = p_clock() ? hsv(hourOfDay() / 24.0, 0.5, 0.12) : float3(0.0);
    float3 c = back + p_color() * glow + float3(1.0) * ring * 0.6;
    return float4(saturate(c), 1.0);
}
