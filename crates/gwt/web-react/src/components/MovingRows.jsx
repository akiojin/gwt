import { Component, createRef } from "react";
import { mayShowChange, placesOf, slideFrom } from "../hosts/motion.js";

// A list whose rows slide when their order changes. `order` names the rows in
// their order: while it stays the same, nothing is measured. When the person
// asks for other rows, `scene` changes with it and the list is simply redrawn.
export class MovingRows extends Component {
  list = createRef();

  getSnapshotBeforeUpdate(before) {
    const { order, scene } = this.props, list = this.list.current;
    return before.order !== order && before.scene === scene && mayShowChange(list?.ownerDocument?.defaultView) ? placesOf(list) : null;
  }

  componentDidUpdate(_props, _state, places) {
    if (places) slideFrom(this.list.current, places);
  }

  render() {
    const { order: _order, scene: _scene, as: List = "div", ...rest } = this.props;
    return <List ref={this.list} {...rest} />;
  }
}
