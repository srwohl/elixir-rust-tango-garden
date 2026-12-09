//// Tango values exchanged by clients and servers.

/// Scalar values retain their Tango wire types. For example, `Short` and `Long`
/// both hold a Gleam `Int` but differ in their wire representation and range.
/// Array values are supported for commands, not attributes.
pub type Value {
  Void
  Boolean(Bool)
  Short(Int)
  Long(Int)
  Long64(Int)
  UnsignedShort(Int)
  UnsignedLong(Int)
  UnsignedLong64(Int)
  UnsignedChar(Int)
  Float32(Float)
  Float64(Float)
  Text(String)
  LongArray(List(Int))
  StringArray(List(String))
  LongStringArray(longs: List(Int), strings: List(String))
}
