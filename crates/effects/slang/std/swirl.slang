//! name Swirl
//! description A rainbow turning about a point, like a colour wheel: the hue follows the angle round the centre.
//! param speed float 0.15 -2 2 "Turns per second"
//! param arms float 1 1 8 "Colour wheels round the centre"
//! param twist float 0.0 -4 4 "How much the colours spiral with distance"
//! param center point 0 0 "Where it is centred, in canvas units: drag its marker on the canvas"
//! param brightness float 1 0 1
float4 effect(Sample s)
{
    float2 p = (s.pos - p_center()) / max(viewSize().y, 1e-3);
    float2 pr = polar(p);
    float h = pr.x / TAU * p_arms() + pr.y * p_twist() - time() * p_speed();
    return float4(hsv(h, 1.0, p_brightness()), 1.0);
}
