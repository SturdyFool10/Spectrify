//! name Solid
//! description One colour everywhere.
//! param color color 1 1 1
float4 effect(Sample s)
{
    return float4(p_color(), 1.0);
}
