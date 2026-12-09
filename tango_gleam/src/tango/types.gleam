//// Tango data types used to describe commands and attributes.

/// Supported wire types. `Void` and the array types are command-only.
pub type ValueType {
  Void
  Boolean
  Short
  Long
  Long64
  UnsignedShort
  UnsignedLong
  UnsignedLong64
  UnsignedChar
  Float32
  Float64
  Text
  LongArray
  StringArray
  LongStringArray
}
