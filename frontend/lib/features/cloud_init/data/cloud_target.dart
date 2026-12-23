/// The image that a text is for. [version] is the number of a release that has a
/// name.
typedef CloudTarget = ({
  String os,
  String release,
  String? version,
  String arch,
});
