import { Address as Addr } from "./common";
export type Mode = "a" | "b";
/** A spec. */
export interface Spec {
  /** The name of the thing. @minLength 1 */
  name: string;
  /** How many replicas. @minimum 0 @maximum 10 */
  replicas?: number;
  tags: string[];
  mode: Mode;
  address?: Addr;
}
