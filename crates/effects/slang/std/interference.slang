//! name Interference
//! description Rings spreading from two moving points and crossing: where they meet, bright and dark bands appear.
//! param speed float 0.4 -3 3
//! param wavelength float 5 0.5 30 "Canvas units between crests"
//! param color1 color 0.1 0.4 1
//! param color2 color 1 0.2 0.5
float4 effect(Sample s)
{
    float t = time() * p_speed();
    float2 c = viewCenter();
    float2 span = viewSize() * 0.3;
    float2 a = c + float2(cos(t * 0.9) * span.x, sin(t * 0.7) * span.y);
    float2 b = c + float2(cos(t * 0.6 + 2.0) * span.x, sin(t * 1.1 + 1.0) * span.y);
    float k = TAU / p_wavelength();
    float w = sin(length(s.pos - a) * k - t * 6.0) + sin(length(s.pos - b) * k - t * 6.0);
    float v = 0.5 + 0.25 * w;
    return float4(lerp(p_color1(), p_color2(), v), 1.0);
}
